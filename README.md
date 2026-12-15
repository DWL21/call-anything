# Call Anything

브라우저에서 한국어로 통화하는 Rust 음성 에이전트입니다. 사용자가 먼저 말하면 Gemini Live가 음성으로 답합니다. 마이크 권한과 접속 코드가 필요합니다.

```mermaid
flowchart LR
  A[브라우저 AudioWorklet] <-->|HTTPS / WSS| B[Cloudflare Tunnel]
  B <-->|로컬 포트| C[Docker · Rust Axum]
  C <-->|인증된 WebSocket| D[Vertex AI Gemini Live]
```

## 로컬 실행

Docker Compose, Google Cloud CLI, Vertex AI API가 활성화된 프로젝트와 추론 권한이 필요합니다. [지원 모델과 리전](https://docs.cloud.google.com/gemini/platform/models/live-api/start-manage-session)을 확인하세요. 개발용 기본 모델은 gemini-3.8-live, 리전은 us-central1, 음색은 Achird입니다.

```sh
umask 077
mkdir -p secrets
cp .env.example .env
# .env에 GCP_PROJECT를 설정하고 CALL_TOKEN에는 다음 명령으로 생성한 값을 입력합니다.
openssl rand -hex 24
gcloud auth application-default login
gcloud auth application-default print-access-token > secrets/token
docker compose up -d --build
```

[localhost:8787](http://localhost:8787)에서 접속 코드를 입력하고 통화를 시작합니다. ‘듣고 있어요’가 표시된 후 말하세요. 로컬 Docker가 UID 65532로 토큰을 읽을 수 있어야 합니다. Linux에서는 컨테이너 사용자에게만 읽기 권한을 부여하세요. 단기 토큰이 만료되면 발급 명령을 다시 실행합니다.

## 서버 배포

- 전용 서비스 계정에 필요한 추론 권한은 `aiplatform.endpoints.predict`입니다. 개인 키는 서버에서만 관리하고 저장소 및 이미지에서 제외합니다. `secrets/token`이 있으면 단기 인증이 우선하므로 상시 배포에서는 이 파일을 두지 않습니다. 서비스 계정 JSON을 `secrets/adc.json`에 두고 디렉터리와 파일을 UID 65532 전용으로 설정합니다. 만료 전에 키를 교체합니다.
- `PUBLIC_ORIGIN`에는 끝 슬래시 없이 실제 HTTPS 출처를 지정합니다. Cloudflare Tunnel의 해당 호스트를 `http://127.0.0.1:8787`에 연결합니다. 외부에 원본 포트를 개방할 필요가 없습니다. [Cloudflare WebSocket 안내](https://developers.cloudflare.com/network/websockets/)
- 접속 코드는 24바이트 이상의 임의 값으로 생성합니다. URL에 포함하지 않습니다. 첫 WebSocket 메시지에서 검증합니다. 세션당 최대 5분입니다. 기본 코드 CALL_TOKEN은 동시에 두 건까지 허용합니다. 추가 코드는 secrets/invites 파일에 한 줄당 하나씩 두고 컨테이너를 재시작하세요. 각 초대 코드는 동시에 한 건만 가능합니다. 코드 파일은 이미지와 Git에 포함되지 않습니다.
- 음성과 전사문은 애플리케이션에서 저장하지 않습니다. 음성은 추론을 위해 Google Cloud로 전송됩니다. 브라우저의 전사 기록은 지우거나 새로고침할 때까지 남습니다.
- 인터넷전화 회선 비용은 없습니다. Vertex AI 사용료와 서버 비용이 발생할 수 있습니다. [계산기](./cost.html)를 내려받아 브라우저에서 열고 [공식 요금](https://cloud.google.com/vertex-ai/generative-ai/pricing)에 맞춰 토큰량을 입력하세요.

## 음성 경로와 검증

- 입력은 16kHz 모노 PCM16 LE 20ms 단위입니다. Rust가 음성을 즉시 전달하고 Gemini의 24kHz 응답을 순차 재생합니다. 인터럽트 수신 시 대기 중인 음성을 취소합니다. 전사 결과를 기다리지 않습니다.
- 말끝 감지 기본값은 350ms입니다. 첫 응답 표시는 마이크 레벨이 기준을 넘은 마지막 순간부터 첫 재생 예약까지의 추정치입니다. 소음이나 기기 출력 지연에 따라 체감과 다를 수 있습니다.
- `cargo test --locked`로 다중 음성 조각과 끼어들기 처리를 확인합니다. Python websockets 15 이상에서 `CALL_TOKEN`과 `PUBLIC_ORIGIN`을 환경 변수로 설정하고 `python3 tests/voice.py sample.pcm`을 실행하면 실제 GCP를 호출합니다. 동의받은 무음 여백이 짧은 16kHz 모노 PCM16 LE 파일을 사용하세요. 이 테스트는 전사 내용을 터미널에 출력합니다.
- 정식 전화 연결 전에 숫자·주소·지명·말 중간 쉼·끼어들기를 실제 기기에서 반복하여 누락률과 지연의 중앙값 및 95백분위를 확인합니다. 이후 수신 전용 SIP 어댑터가 G.711 8kHz와 위 PCM 규격 사이를 변환하고 동일한 통화 프로토콜을 사용하도록 확장할 계획입니다. 현재는 브라우저만 지원합니다.

## 동시 통화와 비용 관리

- 프로세스 하나가 MAX_CALLS(기본 100, 범위 1~100)만큼의 통화 슬롯을 관리합니다. 접속 코드 한도와 전체 한도를 통과한 경우에만 Vertex AI에 연결합니다. 초과 요청에는 busy를 반환합니다. 종료 시 슬롯을 반납합니다. 복제본을 늘리면 전역 한도와 사용자별 한도를 별도로 조정해야 합니다.
- 100개 세션이 쉬지 않고 동시에 송수신할 경우 브라우저 쪽 PCM은 초당 입력 3.2 MB, 출력 4.8 MB이고 Vertex AI 쪽은 Base64 변환으로 약 1.33배입니다. 양방향 중계 시 서버 수신 약 77 Mbps, 송신 약 73 Mbps에 JSON과 네트워크 오버헤드가 더해집니다. 실제 운영 전에는 회선, 프록시, 리전별 쿼터와 지연을 함께 확인하세요.
- `cargo test --release --locked -- --ignored --nocapture`로 로컬 모의 부하 시험을 실행합니다. 100개 클라이언트가 각각 20ms 간격으로 500개 프레임을 보내고, 모의 모델에서 매번 960바이트를 돌려줍니다. 101번째 연결 거절과 종료 후 슬롯 회수도 검증합니다. 외부 네트워크, TLS, Gemini 추론, 장시간 부하는 별도 시험 대상입니다.
- 게이트웨이는 입력이 거의 무음이면 전달을 보류하고 직전 240ms를 보존합니다. 발화 후에는 기본 약 600ms까지 유지합니다. 소음이 크면 전송은 계속될 수 있습니다. 전송량 감소와 청구 토큰 감소는 다를 수 있습니다. 화면에는 API가 반환한 최근 응답의 입력·출력 토큰을 표시합니다. 전체 청구액은 Cloud Billing에서 확인하세요.
- Gemini Live가 최신 정보와 명시적 검색 요청에 Google 검색을 사용합니다. 검색 메타데이터가 오면 쿼리 수와 HTTPS 출처 최대 6개를 보여줍니다. 검색어에 민감한 정보를 넣지 마세요. 무료 검색 쿼리는 다른 모델과 공유합니다. 통화별 시간 제한 외에 일별 비용 차단은 없으므로 운영 규모를 늘리기 전에 예산 알림과 사용자별 일일 한도를 준비하세요.
