mod gate;
use anyhow::{Result, ensure};
use axum::{
    Router,
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    routing::get,
};
use base64::{Engine, engine::general_purpose::STANDARD};
mod flash;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::{env, sync::Arc, time::Duration};
use tokio::{sync::Semaphore, time::timeout};
struct App {
    origin: String,
    codes: HashMap<String, Semaphore>,
    silence: u32,
    slots: Semaphore,
    provider: Option<Arc<dyn gcp_auth::TokenProvider>>,
    endpoint: String,
    http: reqwest::Client,
    voice: String,
    proxy: Option<(String, String)>,
    reasoning: Semaphore,
    backups: Semaphore,
}
#[tokio::main]
async fn main() -> Result<()> {
    let getvar = |k: &str| env::var(k);
    let project = getvar("GCP_PROJECT")?;
    let proxy = if let Some(url) = env::var("REASONING_URL").ok().filter(|s| !s.is_empty()) {
        ensure!(url.starts_with("https://"));
        Some((
            url,
            tokio::fs::read_to_string("/run/private/proxy_token").await?,
        ))
    } else {
        None
    };
    let token = getvar("CALL_TOKEN")?;
    ensure!(token.len() >= 24, "CALL_TOKEN must be at least 24 bytes");
    let provider = if std::path::Path::new("/run/private/token").exists() {
        None
    } else {
        Some(gcp_auth::provider().await?)
    };
    let capacity: usize = getvar("MAX_CALLS")?.parse()?;
    ensure!((1..=100).contains(&capacity));
    let silence: u32 = getvar("SILENCE_MS")?.parse()?;
    ensure!((100..=1500).contains(&silence));
    let mut codes = HashMap::from([(token, Semaphore::new(2))]);
    let path = std::path::Path::new("/run/private/invites");
    if path.try_exists()? {
        for code in std::fs::read_to_string(path)?
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            ensure!(
                code.len() >= 24 && codes.insert(code.into(), Semaphore::new(1)).is_none(),
                "invalid invite"
            );
        }
    }
    let app = Arc::new(App {
        origin: getvar("PUBLIC_ORIGIN")?,
        codes,
        silence,
        slots: Semaphore::new(capacity),
        provider,
        proxy,
        reasoning: Semaphore::new(1),
        backups: Semaphore::new(4),
        voice: getvar("VOICE")?,
        http: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(4))
            .pool_idle_timeout(Duration::from_secs(80))
            .build()?,
        endpoint: format!(
            "https://aiplatform.googleapis.com/v1/projects/{project}/locations/global/publishers/google/models"
        ),
    });
    let warm = app.clone();
    tokio::spawn(async move {
        if !matches!(
            timeout(Duration::from_secs(12), flash::greeting(&warm)).await,
            Ok(Ok(()))
        ) {
            eprintln!("Greeting unavailable");
        }
    });
    let routes = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/mic.js",
            get(|| async {
                (
                    [("content-type", "text/javascript")],
                    include_str!("../web/mic.js"),
                )
            }),
        )
        .route("/health", get(|| async { "ok" }))
        .route("/call", get(upgrade))
        .with_state(app);
    axum::serve(tokio::net::TcpListener::bind("0.0.0.0:8787").await?, routes).await?;
    Ok(())
}

async fn upgrade(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    if headers.get("origin").and_then(|v| v.to_str().ok()) != Some(&app.origin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(2048)
        .max_frame_size(2048)
        .on_upgrade(move |mut client| async move {
            let Ok(Some(Ok(Message::Text(key)))) =
                timeout(Duration::from_secs(5), client.recv()).await
            else {
                return;
            };
            let Some(code) = app.codes.get(key.as_str()) else {
                let _ = client.send(Message::Text("denied".into())).await;
                return;
            };
            let (Ok(_personal), Ok(_permit)) = (code.try_acquire(), app.slots.try_acquire()) else {
                let _ = client.send(Message::Text("busy".into())).await;
                return;
            };
            let status =
                match timeout(Duration::from_secs(300), call(&mut client, app.clone())).await {
                    Ok(Ok(())) => return,
                    Ok(Err(_)) => "failed",
                    Err(_) => "limit",
                };
            let _ = client.send(Message::Text(status.into())).await;
        })
}

async fn call(client: &mut WebSocket, app: Arc<App>) -> Result<()> {
    let mut allow_intro = true;
    let mut unfinished = None;
    let mut gate = gate::Gate::new(app.silence);
    // A short hesitation can trigger an early request. Keep the audio until
    // the first result so we can replace that request with the full question.
    let mut pending: Option<(tokio::time::Instant, Vec<u8>)> = None;
    let mut history = Vec::<Value>::new();
    let mut jobs = tokio::task::JoinSet::new();
    let (mut tx, mut rx) = tokio::sync::mpsc::channel(48);
    client.send(Message::Text("ready".into())).await?;
    loop {
        tokio::select! {
            frame=client.recv()=>match frame.transpose()?{
                Some(Message::Text(cmd)) if allow_intro && cmd=="hello"=>{
                    allow_intro=false;
                    if let Some(audio)=flash::INTRO.get(){
                        client.send(Message::Text(json!({"kind":"ai","text":flash::GREETING}).to_string().into())).await?;
                        client.send(Message::Binary(audio.clone().into())).await?;
                        client.send(Message::Text("end".into())).await?;
                    }
                }
                Some(Message::Binary(pcm)) if pcm.len()==640=>match gate.push(&pcm){
                    gate::Action::Hold=>{},
                    gate::Action::Start=>{
                        allow_intro=false;
                        jobs.abort_all();
                        if pending.as_ref().is_some_and(|(at,_)|at.elapsed()>Duration::from_millis(1200)){
                            pending=None;
                        }
                        (tx,rx)=tokio::sync::mpsc::channel(48);
                        client.send(Message::Text("clear".into())).await?;
                    }
                    gate::Action::End(audio)=>{
                        let audio=if let Some((_,mut prior))=pending.take(){
                            if prior.len()+audio.len()<=30*32000{
                                prior.extend(audio);
                                prior
                            }else{audio}
                        }else{audio};
                        pending=Some((tokio::time::Instant::now(),audio.clone()));
                        let (app,out,mut context)=(app.clone(),tx.clone(),history.clone());
                        if let Some(q)=unfinished.take(){
                            context.push(json!({"role":"user","parts":[{"text":q}]}));
                            context.push(json!({"role":"model","parts":[{"text":"답변 중 사용자가 이어서 말합니다."}]}));
                        }
                        client.send(Message::Text("thinking".into())).await?;
                        jobs.spawn(async move{
                            let start=tokio::time::Instant::now();
                            let input_ms=audio.len()/32;
                            let answer=timeout(Duration::from_secs(25),flash::turn(&app,audio,context,&out)).await;
                            eprintln!("stage=turn input_ms={input_ms} elapsed_ms={} ok={}",start.elapsed().as_millis(),matches!(answer,Ok(Ok(()))));
                            #[cfg(test)] if let Ok(Err(e))=&answer{eprintln!("mock request {e:?}");}
                            if !matches!(answer,Ok(Ok(()))){
                                let _=out.send(flash::Event::Wire(Message::Text("retry".into()))).await;
                            }
                        });
                    }
                },
                Some(Message::Ping(_)|Message::Pong(_))=>{},
                _=>return Ok(())
            },
            Some(event)=rx.recv()=>match event{
                flash::Event::Wire(msg)=>{
                    pending=None;
                    client.send(msg).await?;
                },
                flash::Event::Question(q)=>unfinished=Some(q),
                flash::Event::Done(q,a)=>{
                    unfinished=None;
                    history.push(json!({"role":"user","parts":[{"text":q}]}));
                    history.push(json!({"role":"model","parts":[{"text":a}]}));
                    if history.len()>6 {history.drain(..2);}
                    client.send(Message::Text("end".into())).await?;
                }
            },
            Some(_)=jobs.join_next(),if !jobs.is_empty()=>{}
        }
    }
}

fn sources(content: &Value) -> Vec<Message> {
    let mut result = vec![];
    if content["interrupted"] != true
        && let Some(meta) = content.get("groundingMetadata")
    {
        let queries = meta["webSearchQueries"].as_array().map_or(0, Vec::len);
        let links: Vec<_> = meta["groundingChunks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|chunk| {
                let url = chunk["web"]["uri"].as_str()?;
                url.starts_with("https://")
                    .then(|| json!({"url":url,"title":chunk["web"]["title"]}))
            })
            .take(6)
            .collect();
        if queries > 0 || !links.is_empty() {
            result.push(Message::Text(
                json!({"kind":"search","queries":queries,"links":links})
                    .to_string()
                    .into(),
            ));
        }
    }
    result
}

#[test]
fn search_is_opt_in_by_model_and_only_https_is_forwarded() {
    let frame = json!({"groundingMetadata":{"webSearchQueries":["a","b"],"groundingChunks":[{"web":{"uri":"javascript:alert(1)"}},{"web":{"uri":"https://example.org","title":"출처"}}]},"turnComplete":true});
    let events = sources(&frame);
    let search: Value = serde_json::from_str(events[0].to_text().unwrap()).unwrap();
    assert_eq!(search["queries"], 2);
    assert_eq!(search["links"].as_array().unwrap().len(), 1);
    assert_eq!(events.len(), 1);
    assert!(sources(&json!({})).is_empty());
}

#[cfg(test)]
mod load_test;
