use super::*;
use crate::flash::{Stream, auth};
use tokio::time::Instant;

const SYSTEM:&str="한국어 전화 도우미 콜애니. 마지막 음성만 transcript에 그대로 받아쓰세요. 이전 대화는 참고 자료입니다. 이전 질문에 다시 답하거나 답변을 반복하지 마세요. 불명확하면 추측하지 말고 한 가지만 되물으세요. 음성이 없으면 silence.
reply는 자연스러운 해요체로 결론부터 두 문장 이내, text에 답변. 일상 질문·일반적인 기차 소요시간은 reply로 바로 답하세요. 시간표나 실시간 경로만 search. 실제 주문 접수, 예약, 전화, 결제 불가. 주문은 초안 정리만 가능. 가격과 재고 추측 금지.
search는 웹 요청·날씨·최신 정보, reason은 복잡한 추론·다단계 계산·하이드로젠 요청, codex는 명시적 코덱스 추론 요청. 이때 text는 정정까지 반영한 독립적인 한국어 질문만, 개인정보 제외. 이전 조회 취소는 cancel.
음식 주문 변경은 edit. items에는 변경하는 메뉴만 name(옵션 포함), count(변경 후 총수량, 삭제는 0). 추가는 기존 수량에 합산. 안 바뀐 메뉴는 생략. method는 새로 명시한 포장·매장·배달만. 모호하면 reply로 물으세요. 주문 전체 취소만 reset. 주문 내역 재확인은 review. 도구나 주문 처리 안내는 서버가 하니 별도로 작성하지 마세요.";

pub fn request(audio: String, history: Vec<Value>, draft: String, active: Option<String>) -> Value {
    let context = json!({"recent":history,"order":draft,"pending":active});
    let schema = json!({"type":"OBJECT","required":["transcript","action"],
        "properties":{
            "transcript":{"type":"STRING"},
            "action":{"type":"STRING","enum":["reply","edit","review","reset","search","reason","codex","cancel","silence"]},
            "text":{"type":"STRING"},
            "items":{"type":"ARRAY","items":{"type":"OBJECT","required":["name","count"],"properties":{"name":{"type":"STRING"},"count":{"type":"INTEGER"}}}},
            "method":{"type":"STRING","enum":["포장","매장","배달"]}
        },"propertyOrdering":["transcript","action","text","items","method"]});
    json!({"systemInstruction":{"parts":[{"text":SYSTEM}]},
    "generationConfig":{"thinkingConfig":{"thinkingLevel":"MINIMAL"},"maxOutputTokens":480,"temperature":0.15,"responseMimeType":"application/json","responseSchema":schema},
    "contents":[{"role":"user","parts":[{"text":format!("이전 대화와 주문 초안 참고 자료 {context}\n다음 새 발화만 처리하세요.")},{"inlineData":{"mimeType":"audio/wav","data":audio}}]}]})
}

const FAST: &str = "gemini-3.1-flash-lite";
const BACKUP: &str = "gemini-3.5-flash-lite";
const HYDROGEN: &str = "gemini-4-hydrogen";

fn price(model: &str, u: &Value) -> f64 {
    let count = |k: &str| u[k].as_f64().unwrap_or_default();
    let input = count("promptTokenCount");
    let output = count("candidatesTokenCount") + count("thoughtsTokenCount");
    match model {
        HYDROGEN => 1.65 * input + 8.25 * output,
        BACKUP => 0.30 * input + 2.50 * output,
        _ => {
            let audio = u["promptTokensDetails"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|d| d["modality"] == "AUDIO")
                .map(|d| d["tokenCount"].as_f64().unwrap_or_default())
                .sum::<f64>();
            0.25 * (input + audio) + 1.5 * output
        }
    }
}

async fn generate(app: &App, token: &str, model: &str, body: &Value) -> Result<(String, f64)> {
    let base = if model == HYDROGEN {
        app.base
            .replace(
                "aiplatform.googleapis.com",
                "aiplatform.eu.rep.googleapis.com",
            )
            .replace("/locations/global/", "/locations/eu/")
    } else {
        app.base.clone()
    };
    let mut stream = Stream::request(app, token, model, body, &base).await?;
    let mut raw = String::new();
    let mut cost = 0.;
    let mut complete = false;
    while let Some(data) = stream.next().await? {
        let candidate = &data["candidates"][0];
        for p in candidate["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if p["thought"] != true
                && let Some(t) = p["text"].as_str()
            {
                raw.push_str(t)
            }
        }
        if let Some(reason) = candidate["finishReason"].as_str() {
            complete = reason == "STOP";
        }
        if let Some(u) = data.get("usageMetadata") {
            cost = price(model, u);
        }
    }
    ensure!(complete && !raw.trim().is_empty());
    Ok((raw, cost))
}

async fn recognize_once(
    app: &App,
    token: &str,
    model: &str,
    body: &Value,
    start: Instant,
) -> Result<(Value, f64)> {
    let (raw, cost) = generate(app, token, model, body).await?;
    let data: Value = serde_json::from_str(&raw)?;
    ensure!(data["transcript"].is_string());
    match data["action"].as_str() {
        Some("reply") => ensure!(data["text"].as_str().is_some_and(|s| !s.trim().is_empty())),
        Some(
            "edit" | "review" | "reset" | "search" | "reason" | "codex" | "cancel" | "silence",
        ) => {}
        _ => anyhow::bail!("invalid action"),
    }
    eprintln!(
        "stage=standard model={model} elapsed_ms={}",
        start.elapsed().as_millis()
    );
    Ok((data, cost))
}

pub async fn recognize(app: &App, body: Value) -> Result<(Value, f64)> {
    static BACKUPS: Semaphore = Semaphore::const_new(6);
    let key = auth(app).await?;
    let token = key.trim();
    let start = Instant::now();
    let run = async {
        let primary = recognize_once(app, token, FAST, &body, start);
        tokio::pin!(primary);
        let secondary = || recognize_once(app, token, BACKUP, &body, start);
        match timeout(Duration::from_millis(1900), &mut primary).await {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(_)) => {
                let _slot = BACKUPS.try_acquire()?;
                return secondary().await;
            }
            Err(_) => {}
        }
        // Keep the initial request alive if it is already close to completion.
        let Ok(_slot) = BACKUPS.try_acquire() else {
            return primary.await;
        };
        eprintln!("stage=standard backup=true");
        let fallback = secondary();
        tokio::pin!(fallback);
        tokio::select! {
            result=&mut primary=>match result {Ok(v)=>Ok(v),Err(_)=>fallback.await},
            result=&mut fallback=>match result {Ok(v)=>Ok(v),Err(_)=>primary.await},
        }
    };
    timeout(Duration::from_millis(5100), run).await?
}

async fn reason(app: &App, q: &str) -> Result<Value> {
    ensure!(!q.is_empty() && q.chars().count() <= 800);
    let key = auth(app).await?;
    let body = json!({"systemInstruction":{"parts":[{"text":"한국어 통화 중입니다. 주어진 문제만 풀고 결론과 핵심 근거를 해요체 두 문장 이내로 답하세요. 도구나 실시간 검색, 실제 주문이나 예약을 수행했다고 하지 마세요."}]},
        "contents":[{"role":"user","parts":[{"text":q}]}],
        "generationConfig":{"thinkingConfig":{"thinkingLevel":"LOW"},"maxOutputTokens":512}});
    let (answer, cost) = generate(app, key.trim(), HYDROGEN, &body).await?;
    Ok(json!({"answer":answer,"micro":cost,"provider":"Hydrogen"}))
}

/// For standard calls only. The voice session stays available while reasoning.
pub async fn resolve(app: Arc<App>, name: String, q: String) -> (String, Value) {
    static SLOTS: Semaphore = Semaphore::const_new(2);
    static RETRY: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let cooling = RETRY
        .lock()
        .unwrap()
        .is_some_and(|until| until > Instant::now());
    if name == "reason"
        && !cooling
        && let Ok(_permit) = SLOTS.try_acquire()
    {
        let start = Instant::now();
        let result = timeout(Duration::from_millis(4600), reason(&app, &q)).await;
        eprintln!(
            "tool=hydrogen ok={} elapsed_ms={}",
            matches!(result, Ok(Ok(_))),
            start.elapsed().as_millis()
        );
        if let Ok(Ok(value)) = result {
            return (q, value);
        }
        *RETRY.lock().unwrap() = Some(Instant::now() + Duration::from_secs(30));
    }
    let name = if name == "codex" {
        "reason".to_string()
    } else {
        name
    };
    let (q, mut value) = tools::Job {
        id: q.clone(),
        name,
    }
    .run(app, q)
    .await;
    value["provider"] = json!("Codex");
    value["micro"] = json!(0);
    (q, value)
}

#[test]
fn counts_thinking_and_audio() {
    let usage = json!({"promptTokenCount":192,"thoughtsTokenCount":168,"candidatesTokenCount":25,"promptTokensDetails":[{"modality":"AUDIO","tokenCount":100}]});
    assert!((price(HYDROGEN, &usage) - 1909.05).abs() < 0.001);
    assert_eq!(price(FAST, &usage), 362.5);
}

#[tokio::test]
async fn incomplete_primary_does_not_overwrite_a_draft() {
    let router = Router::new().fallback(|uri: axum::http::Uri| async move {
        let (action, finish) = if uri.path().contains(FAST) {
            ("reset", "MAX_TOKENS")
        } else {
            assert!(uri.path().contains(BACKUP));
            ("review", "STOP")
        };
        let reply = json!({"action":action,"transcript":"주문 알려줘"}).to_string();
        let chunk =
            json!({"candidates":[{"finishReason":finish,"content":{"parts":[{"text":reply}]}}]});
        format!("data: {chunk}\n\n")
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
    let (v, _) = recognize(&app, json!({})).await.unwrap();
    assert_eq!(v["action"], "review");
    server.abort();
}
