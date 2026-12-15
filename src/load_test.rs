use super::*;
use tokio::{net::TcpListener, task::JoinSet, time::Instant};
use tokio_tungstenite::connect_async;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "100 concurrent sessions against a loopback model, no cloud credentials"]
async fn hundred_calls() {
    timeout(Duration::from_secs(45), exercise()).await.unwrap();
}

async fn exercise() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}", upstream.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((conn, _)) = upstream.accept().await {
            tokio::spawn(async move {
                conn.set_nodelay(true).unwrap();
                let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
                ws.next().await.unwrap().unwrap();
                ws.send(Frame::text(r#"{"setupComplete":{}}"#))
                    .await
                    .unwrap();
                let response=json!({"serverContent":{"modelTurn":{"parts":[{"inlineData":{"data":STANDARD.encode([1_u8;960])}}]}}}).to_string();
                while let Some(Ok(Frame::Text(_))) = ws.next().await {
                    if ws.send(Frame::text(response.clone())).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let app = Arc::new(App {
        http: reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .build()
            .unwrap(),
        voice: String::new(),
        base: String::new(),
        proxy: tools::Proxy::new().unwrap(),
        origin: "http://localhost".into(),
        provider: None,
        endpoint,
        slots: Semaphore::new(100),
        codes: (0..101)
            .map(|i| (i.to_string(), Semaphore::new(1)))
            .collect(),
        silence: 350,
        setup: json!({"setup":{}}),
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
            let mut timings = Vec::new();
            for i in 0..500 {
                tokio::time::sleep_until(start + Duration::from_millis(i * 20)).await;
                let now = Instant::now();
                ws.send(Frame::binary(vec![3; 640])).await.unwrap();
                let answer = ws.next().await.unwrap().unwrap();
                assert!(answer.is_binary() && answer.len() == 960);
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
        "100 calls, {} frames, #101 busy, elapsed {:?}, loopback p95 {} us",
        timings.len(),
        start.elapsed(),
        timings[timings.len() * 95 / 100]
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(app.slots.available_permits(), 100);
}
