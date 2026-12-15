use super::*;
use axum::routing::post;
use futures_util::{SinkExt, StreamExt};
use tokio::{net::TcpListener, task::JoinSet, time::Instant};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message as Frame, client::IntoClientRequest},
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "100 concurrent sessions against a loopback model, no cloud credentials"]
async fn hundred_calls() {
    timeout(Duration::from_secs(45), exercise()).await.unwrap();
}

async fn exercise() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", upstream.local_addr().unwrap());
    let mock =
        Router::new().route(
            "/{model}",
            post(
                |axum::extract::Path(model): axum::extract::Path<String>,
                 _body: axum::body::Bytes| async move {
                    let part = if model.contains("tts") {
                        json!({"inlineData":{"data":STANDARD.encode([1u8;960])}})
                    } else {
                        json!({"text":"질문\n테스트입니다."})
                    };
                    format!(
                        "data: {}\r\n\r\n",
                        json!({"candidates":[{"content":{"parts":[part]}}]})
                    )
                },
            ),
        );
    tokio::spawn(async move { axum::serve(upstream, mock).await.unwrap() });
    let app = Arc::new(App {
        origin: "http://localhost".into(),
        provider: None,
        endpoint,
        slots: Semaphore::new(100),
        codes: (0..101)
            .map(|i| (i.to_string(), Semaphore::new(1)))
            .collect(),
        silence: 350,
        http: reqwest::Client::new(),
        voice: "Achird".into(),
        proxy: None,
        reasoning: Semaphore::new(1),
        backups: Semaphore::new(4),
    });
    let routes = Router::new()
        .route("/call", get(upgrade))
        .with_state(app.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let connect = move |i: usize| async move {
        let mut req = format!("ws://{addr}/call").into_client_request().unwrap();
        req.headers_mut()
            .insert("origin", "http://localhost".parse().unwrap());
        let (mut ws, _) = connect_async(req).await.unwrap();
        ws.send(Frame::text(i.to_string())).await.unwrap();
        let reply = ws.next().await.unwrap().unwrap();
        (ws, reply)
    };
    let mut opening = JoinSet::new();
    for i in 0..100 {
        opening.spawn(connect(i));
    }
    let mut sockets = vec![];
    while let Some(r) = opening.join_next().await {
        let (ws, msg) = r.unwrap();
        assert_eq!(msg, Frame::text("ready"));
        sockets.push(ws);
    }
    assert_eq!(app.slots.available_permits(), 0);
    assert_eq!(connect(100).await.1, Frame::text("busy"));
    let mut streams = JoinSet::new();
    let start = Instant::now();
    for mut ws in sockets {
        streams.spawn(async move {
            let mut timings = vec![];
            for round in 0..5 {
                for i in 0..100 {
                    tokio::time::sleep_until(start + Duration::from_millis((round * 100 + i) * 20))
                        .await;
                    let frame = if i < 35 {
                        (0..320)
                            .flat_map(|j| {
                                (((((i * 320 + j) as f32) * 0.09).sin() * 10000.) as i16)
                                    .to_le_bytes()
                            })
                            .collect::<Vec<_>>()
                    } else {
                        vec![0; 640]
                    };
                    ws.send(Frame::binary(frame)).await.unwrap();
                }
                let mut got_audio = false;
                let mut now = Instant::now();
                loop {
                    let answer = ws.next().await.unwrap().unwrap();
                    if answer.is_binary() {
                        assert_eq!(answer.len(), 960);
                        got_audio = true;
                    } else if answer == Frame::text("thinking") {
                        now = Instant::now();
                    } else if answer == Frame::text("end") {
                        break;
                    } else {
                        assert_ne!(answer, Frame::text("retry"))
                    }
                }
                assert!(got_audio);
                timings.push(now.elapsed().as_micros());
            }
            ws.close(None).await.unwrap();
            timings
        });
    }
    let mut timings = Vec::new();
    while let Some(t) = streams.join_next().await {
        timings.extend(t.unwrap());
    }
    timings.sort_unstable();
    println!(
        "100 calls, {} turns, #101 busy, elapsed {:?}, buffered read p95 {} us",
        timings.len(),
        start.elapsed(),
        timings[timings.len() * 95 / 100]
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(app.slots.available_permits(), 100);
}
