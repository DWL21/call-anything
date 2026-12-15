# Call Anything

브라우저에서 한국어로 통화하는 Rust 음성 에이전트입니다. 통화가 연결되면 콜애니가 먼저 인사합니다. 말하는 중간에 끼어들어 질문을 정정할 수 있습니다. 마이크 권한과 접속 코드가 필요합니다.

```mermaid
flowchart LR
  A[브라우저 AudioWorklet] <-->|HTTPS / WSS| B[Cloudflare Tunnel]
  B <-->|로컬 포트| C[Docker · Rust Axum]
  C -->|질문 음성| D[Vertex AI Gemini 3.8 Flash]
  D -->|일반 답변| T[Gemini 3.8 Flash-Lite TTS]
  D -->|최신 정보| S[Google 검색] --> T
  D -->|심화 질문 텍스트| R[선택적 Codex 프록시] --> T
  T -->|24 kHz PCM| C
```

## 로컬 실행

Docker Compose, Google Cloud CLI, Vertex AI API가 활성화된 프로젝트와 추론 권한이 필요합니다. [Gemini 3.8 Flash](https://docs.cloud.google.com/gemini/platform/models/gemini/3-8-flash)와 [Gemini 3.8 Flash-Lite TTS](https://docs.cloud.google.com/gemini/platform/models/text-to-speech)를 사용합니다. 기본 음색은 Achird입니다.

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

## 대화 처리

- 브라우저에서 16kHz 모노 PCM16 LE를 20ms마다 보냅니다. 서버의 WebRTC VAD가 직전 약 240ms를 포함해 발화를 모읍니다. 발화 끝 무음은 기본 350ms입니다. 최대 30초 단위로 인식하고, 응답 전 짧은 쉼 뒤에 다시 말하면 이전 발화를 합쳐 재요청합니다.
- Flash가 한 번의 요청으로 전사와 응답 경로를 정합니다. 일반 질문은 같은 요청에서 답합니다. Flash는 미국 멀티 리전을 먼저 사용합니다. 답변이 3.1초(검색은 4.2초) 안에 완성되지 않거나 오류가 발생하면 캐나다 리전으로 추가 요청을 보냅니다. 동시 추가 요청은 최대 4개이며 먼저 완성된 유효한 응답 한 개만 사용합니다. 일반 추론은 7.2초, 검색은 8.8초 한도입니다. 취소된 요청에도 요금이 발생할 수 있습니다.
- 최신 정보는 별도 Flash 요청에서 Google 검색을 수행합니다. 출처가 없거나 8.8초가 지나면 확인 실패를 안내합니다. 검색 중에는 질문에 맞춰 짧게 안내합니다.
- 심화 질문에만 선택적으로 REASONING_URL의 HTTPS 프록시를 사용합니다. 이때 서버의 secrets/proxy_token에 도구 사용이 제한된 전용 인증값을 넣습니다. 프록시 요청은 텍스트 질문과 직전 질문·답변 한 쌍을 포함한 prompt, model, effort 필드를 사용하고 응답에서 answer를 읽습니다. 기본값은 gpt-6.2-sol, low입니다. 한 번에 1건만 허용하며 4.6초 초과·혼잡·인증 실패 시 Flash의 답을 사용합니다. 프록시를 지정하지 않으면 Flash만 사용합니다.
- 최근 세 번의 질의응답을 통화 메모리에 유지합니다. 새 발화가 들어오면 진행 중인 작업과 재생을 취소합니다. 브라우저 음성 합성은 사용하지 않습니다. 음성 합성은 global 엔드포인트에서 처리합니다. 서버 시작 시 고정 인사만 합성해 메모리에 보관하고, 답변은 Gemini TTS 출력이 도착하는 대로 140ms 재생 여유를 두고 이어 붙입니다.
- 화면에 표시되는 토큰 수는 완료된 요청의 참고값입니다. [Vertex AI 요금](https://cloud.google.com/vertex-ai/generative-ai/pricing) 및 [음성 합성 요금](https://cloud.google.com/text-to-speech/pricing)을 참고하세요. 검색, 중복 요청, 취소, 추론, 프록시 비용은 청구서로 확인합니다.

## 운영과 검증

프로세스당 MAX_CALLS 한도는 최대 100입니다. 코드별 동시 접속 수와 전체 한도 초과 시 busy를 반환합니다. 실서비스 처리량은 모델별 요청·토큰 할당량, 서버와 회선 상황에 따라 달라집니다. 일별 비용 차단은 없습니다. 현재 서비스는 웹 통화 전용이며 SMS, 일반 전화 연결, 장기 개인화 메모리는 제공하지 않습니다.

- `cargo test --locked`로 기본 동작을 검사합니다.
- `cargo test --release --locked -- --ignored --nocapture`는 100개 연결에서 각 5번씩 모의 HTTP 추론과 합성을 수행합니다. 101번째 연결 거절과 슬롯 반환도 확인합니다. 실제 GCP 동시 추론, WAN, 장시간 부하는 포함하지 않습니다.
- Python websockets 15 이상으로 CALL_TOKEN과 PUBLIC_ORIGIN을 설정하고 `python3 tests/voice.py sample.pcm`을 실행하면 실제 API를 호출합니다. 짧은 무음 여백의 16kHz 모노 PCM16 LE 파일을 사용하세요. 이 시험은 전사 내용을 터미널에 출력합니다.

서버에서 `docker compose logs --timestamps --since 15m voice`로 지연을 점검합니다. flash·search의 first_ms는 요청 시작부터 선택한 응답의 첫 텍스트까지, ms는 완성까지의 시간입니다. tts의 first_ms는 합성 요청부터 첫 음성 데이터까지입니다. turn의 elapsed_ms는 발화 종료 판정부터 답변 전송 작업이 끝날 때까지이며 브라우저 재생 지연과 다릅니다. 이 로그에는 발화, 전사문, 답변, 접속 코드를 넣지 않습니다.
