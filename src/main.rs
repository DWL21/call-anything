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
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{env, sync::Arc, time::Duration};
use tokio::{sync::Semaphore, time::timeout};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message as Frame, client::IntoClientRequest},
};

struct App {
    origin: String,
    token: String,
    slots: Semaphore,
    provider: Option<Arc<dyn gcp_auth::TokenProvider>>,
    location: String,
    setup: Value,
}
fn setup(project: &str, location: &str, model: &str, voice: &str, silence: u32) -> Value {
    json!({"setup":{
        "model":format!("projects/{project}/locations/{location}/publishers/google/models/{model}"),
        "generationConfig":{"responseModalities":["AUDIO"],"speechConfig":{"voiceConfig":{"prebuiltVoiceConfig":{"voiceName":voice}}}},
        "systemInstruction":{"parts":[{"text":"한국어로 통화하는 AI 도우미예요. 상대가 말을 마치면 바로 핵심부터 편안한 해요체로 한두 문장씩 대답하세요. 한국에서 일상 통화하듯 자연스럽게 말하고, 번역투나 과한 추임새, 목록 낭독은 피하세요. 숫자, 날짜와 단위는 문맥에 맞춰 읽으세요. 잘 안 들린 부분만 짧게 되물으세요. 실시간 조회나 실제로 수행하지 않은 일을 했다고 말하지 마세요."}]},
        "inputAudioTranscription":{},"outputAudioTranscription":{},
        "realtimeInputConfig":{"automaticActivityDetection":{"silenceDurationMs":silence}}
    }})
}

#[tokio::main]
async fn main() -> Result<()> {
    let getvar = |k: &str| env::var(k);
    let project = getvar("GCP_PROJECT")?;
    let location = getvar("LOCATION")?;
    ensure!(
        location
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    );
    let token = getvar("CALL_TOKEN")?;
    ensure!(token.len() >= 24, "CALL_TOKEN must be at least 24 bytes");
    let provider = if std::path::Path::new("/run/private/token").exists() {
        None
    } else {
        Some(gcp_auth::provider().await?)
    };
    let app = Arc::new(App {
        origin: getvar("PUBLIC_ORIGIN")?,
        token,
        slots: Semaphore::new(2),
        provider,
        setup: setup(
            &project,
            &location,
            &getvar("GEMINI_MODEL")?,
            &getvar("VOICE")?,
            getvar("SILENCE_MS")?.parse()?,
        ),
        location,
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
            if key.as_str() != app.token {
                let _ = client.send(Message::Text("denied".into())).await;
                return;
            }
            let Ok(_permit) = app.slots.try_acquire() else {
                let _ = client.send(Message::Text("busy".into())).await;
                return;
            };
            let status = match timeout(Duration::from_secs(300), call(&mut client, &app)).await {
                Ok(Ok(())) => return,
                Ok(Err(_)) => "failed",
                Err(_) => "limit",
            };
            let _ = client.send(Message::Text(status.into())).await;
        })
}

async fn call(client: &mut WebSocket, app: &App) -> Result<()> {
    let mut live=timeout(Duration::from_secs(12),async{
        let token=match &app.provider{
            Some(p)=>p.token(&["https://www.googleapis.com/auth/cloud-platform"]).await?.as_str().to_owned(),
            None=>tokio::fs::read_to_string("/run/private/token").await?
        };
        let mut req=format!("wss://{}-aiplatform.googleapis.com/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent",app.location).into_client_request()?;
        req.headers_mut().insert("authorization",format!("Bearer {}",token.trim()).parse()?);
        let (mut socket,_)=connect_async_with_config(req,None,true).await?;
        socket.send(Frame::text(app.setup.to_string())).await?;
        Ok::<_,anyhow::Error>(socket)
    }).await??;
    let mut ready = false;
    let deadline = tokio::time::sleep(Duration::from_secs(10));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _=&mut deadline, if !ready=>anyhow::bail!("setup timeout"),
            incoming=client.recv()=> match incoming.transpose()?{
                Some(Message::Binary(pcm)) if ready && pcm.len()==640=>{
                    let msg=json!({"realtimeInput":{"audio":{"mimeType":"audio/pcm;rate=16000","data":STANDARD.encode(pcm)}}});
                    live.send(Frame::text(msg.to_string())).await?;
                }
                Some(Message::Ping(_)|Message::Pong(_))=>continue,
                _=>return Ok(())
            },
            event=live.next()=>{
                let frame=event.transpose()?.ok_or_else(||anyhow::anyhow!("closed"))?;
                if frame.is_close(){anyhow::bail!("upstream closed")}
                if !frame.is_text() && !frame.is_binary(){continue}
                let data:Value=serde_json::from_slice(&frame.into_data())?;
                ensure!(data.get("error").is_none());
                if data.get("setupComplete").is_some(){
                    ready=true;client.send(Message::Text("ready".into())).await?;
                }
                for msg in output(&data["serverContent"])? {client.send(msg).await?}
            }
        }
    }
}

fn output(content: &Value) -> Result<Vec<Message>> {
    let mut result = vec![];
    if content["interrupted"] == true {
        result.push(Message::Text("clear".into()));
    }
    for (key, kind) in [
        ("inputTranscription", "user"),
        ("outputTranscription", "ai"),
    ] {
        if let Some(text) = content[key]["text"].as_str() {
            result.push(Message::Text(
                json!({"kind":kind,"text":text}).to_string().into(),
            ));
        }
    }
    if content["interrupted"] != true {
        for part in content["modelTurn"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(b64) = part["inlineData"]["data"].as_str() {
                result.push(Message::Binary(STANDARD.decode(b64)?.into()));
            }
        }
    }
    if content["turnComplete"] == true {
        result.push(Message::Text("end".into()))
    }
    Ok(result)
}

#[test]
fn interruption_discards_stale_audio() {
    let frame = json!({"modelTurn":{"parts":[{"inlineData":{"data":"AAA="}},{"inlineData":{"data":"AQI="}}]}});
    assert_eq!(output(&frame).unwrap().len(), 2);
    let mut interrupted = frame;
    interrupted["interrupted"] = true.into();
    assert_eq!(
        output(&interrupted).unwrap(),
        vec![Message::Text("clear".into())]
    );
}
