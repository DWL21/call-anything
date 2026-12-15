use super::*;
use tokio::sync::mpsc;

pub enum Event {
    Wire(Message),
    Listening,
    Done(String, String),
    Request(String, String),
    Cost(f64),
    Cancel,
    State(order::Draft),
}
type Out = mpsc::Sender<Event>;

pub const GREETING: &str = "안녕하세요, AI 도우미 콜애니예요. 무엇을 도와드릴까요?";
pub static INTRO: tokio::sync::OnceCell<Vec<u8>> = tokio::sync::OnceCell::const_new();

async fn text(out: &Out, value: Value) -> Result<()> {
    out.send(Event::Wire(Message::Text(value.to_string().into())))
        .await?;
    Ok(())
}

fn wav(audio: Vec<u8>) -> String {
    let size = audio.len() as u32;
    let mut buf = Vec::with_capacity(audio.len() + 44);
    buf.extend(b"RIFF");
    buf.extend((size + 36).to_le_bytes());
    buf.extend(b"WAVEfmt ");
    buf.extend(16u32.to_le_bytes());
    buf.extend([1, 0, 1, 0]);
    buf.extend(16000u32.to_le_bytes());
    buf.extend(32000u32.to_le_bytes());
    buf.extend([2, 0, 16, 0]);
    buf.extend(b"data");
    buf.extend(size.to_le_bytes());
    buf.extend(audio);
    STANDARD.encode(buf)
}

pub(crate) struct Stream {
    response: reqwest::Response,
    buf: Vec<u8>,
}
impl Stream {
    pub(crate) async fn request(
        app: &App,
        token: &str,
        model: &str,
        body: &Value,
        base: &str,
    ) -> Result<Self> {
        let url = format!("{base}/{model}:streamGenerateContent?alt=sse");
        let response = app
            .http
            .post(url)
            .bearer_auth(token)
            .json(body)
            .send()
            .await?;
        if !response.status().is_success() {
            eprintln!("{model} status {}", response.status());
            anyhow::bail!("provider error")
        }
        Ok(Self {
            response,
            buf: vec![],
        })
    }
    pub(crate) async fn next(&mut self) -> Result<Option<Value>> {
        loop {
            if let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<_> = self.buf.drain(..=i).collect();
                if let Some(payload) = line.strip_prefix(b"data:") {
                    let data: Value = serde_json::from_slice(payload)?;
                    ensure!(data.get("error").is_none());
                    return Ok(Some(data));
                }
            } else if let Some(chunk) = self.response.chunk().await? {
                self.buf.extend_from_slice(&chunk);
                ensure!(self.buf.len() <= 4_000_000);
            } else {
                return Ok(None);
            }
        }
    }
}

// Only race up to the first playable chunk. Never replay a partial sentence.
async fn first_audio(app: &App, token: &str, body: &Value) -> Result<(Stream, Value, f64)> {
    static BACKUPS: Semaphore = Semaphore::const_new(3);
    let fetch = |backup: bool| async move {
        let model = if backup {
            "gemini-3.8-flash-tts"
        } else {
            "gemini-3.8-flash-lite-tts"
        };
        let mut stream = Stream::request(app, token, model, body, &app.base).await?;
        while let Some(data) = stream.next().await? {
            if data["candidates"][0]["content"]["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|p| {
                    p["inlineData"]["data"]
                        .as_str()
                        .is_some_and(|b| !b.is_empty())
                })
            {
                return Ok((stream, data, if backup { 9. } else { 6. }));
            }
        }
        anyhow::bail!("empty speech")
    };
    let primary = fetch(false);
    tokio::pin!(primary);
    let delay = Duration::from_millis(1250);
    if let Ok(result) = timeout(delay, &mut primary).await {
        if result.is_ok() {
            return result;
        }
        let _permit = BACKUPS.try_acquire()?;
        return fetch(true).await;
    }
    let Ok(_permit) = BACKUPS.try_acquire() else {
        return primary.await;
    };
    eprintln!("stage=tts backup=true");
    let backup = fetch(true);
    tokio::pin!(backup);
    tokio::select! {
        result=&mut primary=>match result{Ok(v)=>Ok(v),Err(_)=>backup.await},
        result=&mut backup=>match result{Ok(v)=>Ok(v),Err(_)=>primary.await},
    }
}

async fn speak(app: &App, token: &str, answer: &str, out: &Out) -> Result<()> {
    let body = json!({"contents":[{"role":"user","parts":[{"text":answer,"speechMetadata":{"style":"한국어로 전화 통화하듯 따뜻하고 또렷하게, 가벼운 속도로 자연스럽게 말해요."}}]}],
        "generationConfig":{"responseModalities":["AUDIO"],"speechConfig":{"voiceConfig":{"voice":app.voice}}}});
    let started = tokio::time::Instant::now();
    let (mut stream, first, output_rate) =
        timeout(Duration::from_secs(5), first_audio(app, token, &body)).await??;
    let mut first = Some(first);
    let mut bytes = 0;
    let mut cost = 0.;
    loop {
        let next = if first.is_some() {
            first.take()
        } else {
            timeout(Duration::from_secs(4), stream.next()).await??
        };
        let Some(data) = next else { break };
        for part in data["candidates"][0]["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(b64) = part["inlineData"]["data"].as_str() {
                let pcm = STANDARD.decode(b64)?;
                if pcm.is_empty() {
                    continue;
                }
                ensure!(pcm.len() % 2 == 0);
                if bytes == 0 {
                    eprintln!("stage=tts first_ms={}", started.elapsed().as_millis());
                }
                bytes += pcm.len();
                out.send(Event::Wire(Message::Binary(pcm.into()))).await?;
            }
        }
        if let Some(u) = data
            .get("usageMetadata")
            .filter(|u| u["totalTokenCount"].is_number())
        {
            cost =
                0.5 * count(u, "promptTokenCount") + output_rate * count(u, "candidatesTokenCount");
        }
    }
    ensure!(bytes > 0);
    out.send(Event::Cost(cost)).await?;
    Ok(())
}

pub(crate) async fn auth(app: &App) -> Result<String> {
    let auth = match &app.provider {
        #[cfg(test)]
        None if app.base.starts_with("http://127.0.0.1:") => "test".to_string(),
        Some(p) => p
            .token(&["https://www.googleapis.com/auth/cloud-platform"])
            .await?
            .as_str()
            .to_owned(),
        None => tokio::fs::read_to_string("/run/private/token").await?,
    };
    Ok(auth)
}

const CHECK: &str = "네, 잘 들려요.";
static HEARD: tokio::sync::OnceCell<Vec<u8>> = tokio::sync::OnceCell::const_new();
const LEAD: &str = "잠시만요, 확인해 볼게요.";
static WAIT: tokio::sync::OnceCell<Vec<u8>> = tokio::sync::OnceCell::const_new();
fn count(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or_default()
}
async fn cache(app: &App, phrase: &str, cell: &tokio::sync::OnceCell<Vec<u8>>) -> Result<()> {
    let key = auth(app).await?;
    let (tx, mut rx) = mpsc::channel(256);
    speak(app, key.trim(), phrase, &tx).await?;
    let mut pcm = vec![];
    while let Ok(Event::Wire(Message::Binary(b))) = rx.try_recv() {
        pcm.extend_from_slice(&b)
    }
    ensure!(!pcm.is_empty());
    let _ = cell.set(pcm);
    Ok(())
}
pub async fn warm(app: Arc<App>) {
    let _ = tokio::join!(
        cache(&app, GREETING, &INTRO),
        cache(&app, LEAD, &WAIT),
        cache(&app, CHECK, &HEARD)
    );
}
async fn say(app: &App, answer: &str, out: &Out) -> Result<()> {
    text(out, json!({"kind":"ai","text":answer})).await?;
    if let Some(pcm) = match answer {
        LEAD => WAIT.get(),
        CHECK => HEARD.get(),
        _ => None,
    } {
        out.send(Event::Wire(Message::Binary(pcm.clone().into())))
            .await?;
    } else {
        speak(app, auth(app).await?.trim(), answer, out).await?;
    }
    Ok(())
}
async fn turn(
    app: &App,
    audio: Vec<u8>,
    history: Vec<Value>,
    order: order::Draft,
    active: Option<String>,
    out: &Out,
) -> Result<()> {
    let paused = tokio::time::Instant::now();
    let body = assistant::request(wav(audio), history, order.summary(), active.clone());
    let (data, cost) = assistant::recognize(app, body).await?;
    out.send(Event::Cost(cost)).await?;
    let q = data["transcript"].as_str().unwrap_or_default().trim();
    let action = data["action"].as_str().unwrap_or_default();
    match boundary::classify(q, action) {
        boundary::Boundary::Quiet => return Ok(()),
        boundary::Boundary::Unfinished => {
            // Listening leaves the raw fragment pending. A new onset aborts this
            // job and rolls the audio into the next request before any action.
            out.send(Event::Listening).await?;
            tokio::time::sleep_until(paused + Duration::from_millis(3300)).await;
            let prompt = "네, 이어서 말씀해 주세요.";
            text(out, json!({"kind":"user","text":q})).await?;
            out.send(Event::Done(q.into(), prompt.into())).await?;
            return say(app, prompt, out).await;
        }
        boundary::Boundary::Complete => {}
    }
    text(out, json!({"kind":"user","text":q})).await?;
    let reply = data["text"].as_str().unwrap_or_default().trim();
    let answer = if is_audio_check(q) {
        CHECK.to_owned()
    } else {
        match action {
            "edit" | "reset" => {
                let changes = if action == "reset" {
                    Ok(order::Draft::default())
                } else {
                    order.patch(&data)
                };
                if let Ok(new) = changes {
                    let answer = new.reply(false);
                    out.send(Event::State(new)).await?;
                    answer
                } else {
                    "어떤 메뉴를 몇 개로 바꿀까요?".into()
                }
            }
            "review" => order.reply(true),
            "search" | "reason" | "codex" => {
                let query = if reply.is_empty() { q } else { reply };
                let name = match action {
                    "search" => "web_search",
                    _ if q.contains("코덱스") => "codex",
                    _ => action,
                };
                if active.as_deref() == Some(query) {
                    "아직 확인 중이에요.".into()
                } else {
                    out.send(Event::Request(name.to_string(), query.to_string()))
                        .await?;
                    LEAD.into()
                }
            }
            "cancel" => {
                out.send(Event::Cancel).await?;
                "네, 조회를 멈출게요.".into()
            }
            "reply" if !reply.is_empty() => reply.to_string(),
            _ => "마지막 부분을 한 번 더 말씀해 주시겠어요?".into(),
        }
    };
    out.send(Event::Done(q.into(), answer.clone())).await?;
    say(app, &answer, out).await
}
pub async fn call(client: &mut WebSocket, app: Arc<App>) -> Result<()> {
    let mut gate = vad::Gate::new(app.silence.min(280));
    let mut history = Vec::<Value>::new();
    let mut order = order::Draft::default();
    let mut jobs = tokio::task::JoinSet::new();
    let mut tasks = tokio::task::JoinSet::new();
    let mut active_query: Option<String> = None;
    let (mut tx, mut rx) = mpsc::channel(48);
    let mut pending: Option<Vec<u8>> = None;
    let mut greeting = true;
    let mut recording = false;
    let mut total = 0.;
    client.send(Message::Text("ready".into())).await?;
    loop {
        tokio::select! {
            frame = client.recv() => {
                match frame.transpose()? {
                    Some(Message::Text(cmd)) if greeting && cmd == "hello" => {
                        greeting = false;
                        if let Some(pcm) = INTRO.get() {
                            client
                                .send(Message::Text(
                                    json!({"kind":"ai","text":GREETING}).to_string().into(),
                                ))
                                .await?;
                            client.send(Message::Binary(pcm.clone().into())).await?;
                            client.send(Message::Text("end".into())).await?;
                        } else {
                            let (a, out) = (app.clone(), tx.clone());
                            jobs.spawn(
                                async move { finish(say(&a, GREETING, &out).await, &out).await },
                            );
                        }
                    }
                    Some(Message::Text(cmd)) if cmd == "cancel" => {
                        tasks.shutdown().await;
                        active_query = None;
                        client.send(Message::Text("cancelled".into())).await?;
                    }
                    Some(Message::Binary(pcm)) if pcm.len() == 640 => match gate.push(&pcm) {
                        vad::Action::Hold => {}
                        vad::Action::Start => {
                            recording = true;
                            greeting = false;
                            jobs.abort_all();
                            gate.resumed(pending.is_some());
                            (tx, rx) = mpsc::channel(48);
                            client.send(Message::Text("clear".into())).await?;
                        }
                        vad::Action::End(audio) => {
                            recording = false;
                            let audio = boundary::join(pending.take(), audio);
                            pending = Some(audio.clone());
                            let active = active_query.clone();
                            let (a, out, context, state) =
                                (app.clone(), tx.clone(), history.clone(), order.clone());
                            client.send(Message::Text("thinking".into())).await?;
                            jobs.spawn(async move {
                                let r = timeout(
                                    Duration::from_secs(15),
                                    turn(&a, audio, context, state, active, &out),
                                )
                                .await;
                                finish(r.unwrap_or_else(|_| Err(anyhow::anyhow!("timeout"))), &out)
                                    .await;
                            });
                        }
                    },
                    Some(Message::Ping(_) | Message::Pong(_)) => {}
                    _ => return Ok(()),
                }
            }
            Some(event) = rx.recv() => {
                match event {
                    Event::Listening => {
                        client.send(Message::Text("listening".into())).await?;
                    }
                    Event::Wire(m) => {
                        pending = None;
                        client.send(m).await?;
                    }
                    Event::Cost(c) => {
                        total += c;
                        client
                            .send(Message::Text(
                                json!({"kind":"usage","micro":total}).to_string().into(),
                            ))
                            .await?;
                    }
                    Event::Done(q, a) => {
                        history.push(json!([q, a]));
                        if history.len() > 6 {
                            history.remove(0);
                        }
                    }
                    Event::State(s) => {
                        client
                            .send(Message::Text(
                                json!({"kind":"order","text":s.summary()})
                                    .to_string()
                                    .into(),
                            ))
                            .await?;
                        order = s;
                    }
                    Event::Cancel => {
                        active_query = None;
                        tasks.shutdown().await;
                        client.send(Message::Text("cancelled".into())).await?;
                    }
                    Event::Request(name, q) => {
                        if active_query.as_ref() == Some(&q) {
                            continue;
                        }
                        active_query = Some(q.clone());
                        tasks.shutdown().await;
                        client
                            .send(Message::Text(
                                json!({"kind":"task","search":name=="web_search"})
                                    .to_string()
                                    .into(),
                            ))
                            .await?;
                        tasks.spawn(assistant::resolve(app.clone(), name, q));
                    }
                }
            }
            Some(_) = jobs.join_next(), if !jobs.is_empty() => {}
            Some(Ok((q, data))) = tasks.join_next(),
                if !tasks.is_empty() && !recording && jobs.is_empty() && rx.is_empty() => {
                active_query = None;
                if let Some(c) = data["micro"].as_f64().filter(|c| *c > 0.) {
                    total += c;
                    client
                        .send(Message::Text(
                            json!({"kind":"usage","micro":total}).to_string().into(),
                        ))
                        .await?;
                }
                let answer = data["answer"]
                    .as_str()
                    .unwrap_or("지금은 확인하기 어려워요. 잠시 뒤 다시 물어봐 주세요.")
                    .split("\n\n")
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(420)
                    .collect::<String>();
                client.send(Message::Text(json!({"kind":"finished","provider":data["provider"],"ok":data.get("error").is_none(),"links":tools::links(&data)}).to_string().into())).await?;
                let (a, out) = (app.clone(), tx.clone());
                jobs.spawn(async move {
                    let _ = out.send(Event::Done(q, answer.clone())).await;
                    finish(say(&a, &answer, &out).await, &out).await;
                });
            }
        }
    }
}
async fn finish(result: Result<()>, out: &Out) {
    let _ = out
        .send(Event::Wire(Message::Text(
            if result.is_ok() { "end" } else { "retry" }.into(),
        )))
        .await;
}

fn is_audio_check(q: &str) -> bool {
    let q: String = q.chars().filter(|c| c.is_alphanumeric()).collect();
    ["내말", "네말", "제말", "제목소리", "내목소리", "잘", ""]
        .iter()
        .any(|prefix| {
            q.strip_prefix(prefix).is_some_and(|tail| {
                matches!(
                    tail,
                    "들려" | "들려요" | "잘들려" | "잘들려요" | "들리세요" | "잘들리세요"
                )
            })
        })
}
#[test]
fn check_does_not_repeat_previous_search() {
    assert!(is_audio_check("네 말 들려?"));
    assert!(!is_audio_check("목소리가 왜 잘 안 들려? 검색해 줘"));
}
#[tokio::test]
async fn delayed_synthesis_plays_only_the_winner() {
    fallback_test(false).await;
}
#[tokio::test]
async fn rate_limit_switches_to_other_voice_model() {
    fallback_test(true).await;
}
#[cfg(test)]
async fn fallback_test(limited: bool) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let router = Router::new().fallback(move |uri: axum::http::Uri| {
        let n = counter.fetch_add(1, Ordering::SeqCst);
        assert!(uri.path().contains(if n == 0 {
            "flash-lite-tts"
        } else {
            "flash-tts"
        }));
        async move {
            if n == 0 && limited {
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            }
            if n == 0 {
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
            let encoded = STANDARD.encode([n as u8, 0]);
            let data =
                json!({"candidates":[{"content":{"parts":[{"inlineData":{"data":encoded}}]}}]});
            format!("data: {data}\n\n").into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let app = App {
        http: reqwest::Client::new(),
        base,
        voice: String::new(),
        provider: None,
        endpoint: String::new(),
        setup: Value::Null,
        slots: Semaphore::new(1),
        silence: 350,
        codes: HashMap::new(),
        origin: String::new(),
        proxy: tools::Proxy::new().unwrap(),
    };
    let (tx, mut rx) = mpsc::channel(8);
    speak(&app, "mock", "테스트", &tx).await.unwrap();
    drop(tx);
    let mut chunks = vec![];
    while let Some(event) = rx.recv().await {
        if let Event::Wire(Message::Binary(pcm)) = event {
            chunks.push(pcm.to_vec())
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(chunks, vec![vec![1, 0]]);
    server.abort();
}
