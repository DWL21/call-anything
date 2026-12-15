# Call Anything

브라우저에서 한국어로 통화하는 Rust 음성 에이전트입니다. 통화가 연결되면 콜애니가 먼저 인사합니다. 말하는 중간에 끼어들어 질문을 정정할 수 있습니다. 마이크 권한과 접속 코드가 필요합니다.

```mermaid
flowchart LR
  A[브라우저 AudioWorklet] <-->|HTTPS / WSS| B[Cloudflare Tunnel]
  B <-->|로컬 포트| C[Docker · Rust Axum]
  C <-->|일반 음성 질문| F[Gemini 3.1 Flash-Lite]
  C <-->|음성 합성| T[Gemini 3.8 Flash-Lite TTS]
  C <-->|실시간 음성| D[Vertex AI Gemini 3.8 Live]
  C <-->|검색 질문과 출처| S[Codex 검색 프록시]
  C <-->|일반 모드 심화 질문| H[Gemini 4 Hydrogen EU]
  C <-->|추론 질문과 결과| R[Codex 추론 프록시]
```

## 로컬 실행

Docker Compose, Google Cloud CLI, Vertex AI API가 활성화된 프로젝트와 추론 권한이 필요합니다. 통화 전에 일반 Gemini 또는 Gemini Live를 선택합니다. 기본값은 일반입니다. 기본 음색은 Achird입니다.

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

브라우저가 16kHz 모노 PCM16 LE 음성을 20ms 단위로 보냅니다.

- 일반 모드 /call/standard 에서는 WebRTC VAD로 발화를 구분합니다. 첫 번째 쉼을 감지하는 기준은 SILENCE_MS와 280ms 중 작은 값입니다. 글로벌 Gemini 3.1 Flash-Lite가 짧은 답변과 전사문을 한 번에 생성하고 Gemini 3.8 Flash-Lite TTS가 음성을 스트리밍합니다. 최근 여섯 쌍의 대화 및 주문 초안을 통화 중에만 유지합니다. 서버 시작 시 공통 인사와 조회 안내 음성을 합성해 메모리에 보관합니다.
- Live 모드 /call 에서는 us-central1의 Gemini 3.8 Live를 사용합니다. 서버는 긴 무음 전송을 줄이고 발화 직전 240ms를 포함합니다. Live가 발화 종료를 판단하고 24kHz 음성을 바로 스트리밍합니다. 발화 끝 무음 설정은 기본 350ms입니다.

일상 대화는 선택한 Gemini 모델이 답합니다. 최신 정보나 복잡한 추론은 모델이 질문을 텍스트로 정리하면 Rust가 별도 작업으로 실행합니다. 사용자는 계속 말할 수 있습니다. 새 작업이 시작되면 이전 결과는 버립니다. Live는 WHEN_IDLE로 결과를 전달합니다. 일반 모드는 진행 중인 발화와 응답 생성이 끝나면 결과를 합성합니다. 도구 선택, 정정 및 취소 인식은 모델 판단에 따릅니다.

### 일반 모드에서 말끝을 판단하는 방법

1. WebRTC VAD가 쉼을 감지하면 인식을 시작합니다. 새 발화가 80ms 연속 감지되면 재생을 멈춥니다. 아직 최종 전사가 전달되지 않은 앞부분은 새 음성과 합쳐 다시 처리합니다. 같은 문장에서 쉼이 반복되면 무음 기준을 140ms씩 늘립니다. 기본 설정에서는 280ms, 420ms, 560ms 순입니다.
2. 음성 모델이 문맥과 어미로 발화 완성 여부를 분류하고 서버도 나열 표현과 머뭇거림을 검사합니다. “두 개랑…”처럼 이어질 말은 주문에 적용하거나 조회를 시작하지 않습니다. 쉼 감지 후 3.3초까지 기다리고 더 말하지 않으면 이어 말해 달라는 안내를 한 번 합니다. 이미 인식에 쓴 시간도 이 대기에 포함됩니다. “어, 음…”이나 “잠시만요”만 들리면 조용히 기다립니다.
3. 완성된 요청은 추가 대기 없이 처리합니다. AI 음성 재생은 다음 발화로 중단할 수 있고 보조 작업은 조회 취소 버튼으로 중단할 수 있습니다. 중간 인식 취소나 재요청에도 과금될 수 있습니다. 한 번에 합칠 수 있는 음성은 최대 30초입니다.

### 일반 모드의 응답과 보조 모델

- Flash-Lite가 마지막 음성의 전사, 응답 종류, 필요한 주문 변경을 JSON으로 반환합니다. 3.1에서 1.9초 내 유효한 결과가 없거나 오류가 발생하면 3.5 Flash-Lite도 호출하고 먼저 완성된 유효한 답변을 씁니다. 추가 호출은 프로세스당 최대 6건, 두 모델을 합친 제한 시간은 5.1초입니다.
- 복잡한 추론은 별도 작업에서 질문 텍스트만 EU 멀티 리전의 Gemini 4 Hydrogen에 전송합니다. LOW, 최대 512 출력 토큰, 동시 2건, 4.6초 한도입니다. 실패하면 Codex로 전환하고 30초 동안 Hydrogen을 쉬게 합니다. 혼잡할 때도 Codex로 보냅니다. 사용자가 Codex를 지정한 추론과 웹 검색은 해당 프록시를 직접 씁니다. Live의 외부 작업 경로는 Codex입니다.
- 통화 중 도구 응답을 기다리며 계속 대화할 수 있습니다. 일반 모드에서 진행 중인 조회는 화면의 조회 취소 버튼으로 중단할 수 있습니다. 이전에 이미 처리된 요청에는 요금이 발생할 수 있습니다.
- 화면 비용에는 완료된 일반 모드 보조 모델 사용량도 포함합니다. Hydrogen은 백만 토큰당 입력 1.65달러, 추론 포함 출력 8.25달러입니다. 일반 응답용 3.5 Flash-Lite는 입력 0.30달러, 출력 2.50달러입니다. [공식 단가](https://cloud.google.com/model-garden/pricing)

### 음식 주문 테스트

일반 모드에서 “김치찌개 두 개랑 된장찌개 한 개 포장해 주세요”, “김치찌개는 한 개로 바꾸고 공깃밥 두 개 추가해 주세요”, “지금까지 주문을 다시 알려 주세요” 순서로 말해 보세요. 화면의 초안에서 두 찌개가 각각 한 개, 공깃밥 두 개, 포장으로 유지되는지 확인합니다. 초안은 모델의 해석이며 실제 메뉴 검증, 결제, 매장 주문 접수 또는 전송은 수행하지 않습니다. Live에서는 대화 기록으로 확인합니다.

### Codex 연결

두 프록시 모두 gpt-6.2-sol과 low 설정을 사용합니다. 연동하지 않은 도구는 호출 시 확인 실패로 처리됩니다.

- 심화 추론은 REASONING_URL에 HTTPS 엔드포인트, secrets/proxy_token에 전용 Bearer 토큰을 설정하세요. 프록시는 prompt, model, effort를 받고 answer를 반환합니다. 외부 도구가 차단된 권한을 사용하세요. 서버 프로세스당 동시 1건, 제한 시간 12초입니다.
- 검색에는 호스트의 Node.js와 인증된 Codex CLI가 필요합니다. deploy/call-search.service의 사용자와 경로, deploy/compose.proxy.yaml의 그룹 번호를 호스트에 맞춥니다. 서비스 사용자 홈의 .local/bin/codex를 사용합니다. 아래 명령은 Ubuntu 예시입니다. 검색은 동시 2건, CLI 실행 시간 20초로 제한합니다. 검색 완료 이벤트와 HTTPS 출처가 있어야 결과를 전달합니다.

```sh
sudo install -m 644 deploy/call-search.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now call-search
docker compose -f compose.yaml -f deploy/compose.proxy.yaml up -d --build
```

화면은 완료된 응답의 usageMetadata를 누적해 환율 1,400원으로 추정합니다. 일반 모드는 추론과 합성을 합산합니다. 시작 시 합성한 공통 음성 비용은 개별 통화에 배분하지 않습니다. Flash-Lite TTS가 첫 음성 전에 실패하거나 1.25초 동안 소리가 오지 않으면 별도 모델 Gemini 3.8 Flash TTS로 동시 최대 3건까지 예비 요청을 허용합니다. 예비 모델의 음성 출력 단가는 백만 토큰당 9달러입니다. 첫 음성이 도착한 요청만 재생합니다. 중단한 요청은 화면 추정치에 빠져도 요금이 발생할 수 있습니다. TTS 단가는 2026년 12월 31일까지의 할인 기준입니다. 이전 문맥 재처리와 추론량에 따라 달라지며 중간에 끊긴 응답은 누락될 수 있습니다. Codex와 인프라 비용은 별도입니다.

## 운영과 검증

프로세스당 MAX_CALLS 한도는 최대 100입니다. 코드별 동시 접속 수와 전체 한도 초과 시 busy를 반환합니다. 실서비스 처리량은 모델별 요청·토큰 할당량, 서버와 회선 상황에 따라 달라집니다. 일별 비용 차단은 없습니다. 현재 서비스는 웹 통화 전용이며 SMS, 일반 전화 연결, 장기 개인화 메모리는 제공하지 않습니다.

- `cargo test --locked`로 기본 동작을 검사합니다.
- `cargo test --release --locked -- --ignored --nocapture`는 100개 연결에서 로컬 모의 Live 서버와 총 50,000개 음성 프레임을 교환합니다. 101번째 연결 거절과 슬롯 반환도 확인합니다. 실제 GCP 동시 추론, WAN, 장시간 부하는 포함하지 않습니다.
- Python websockets 15 이상으로 CALL_TOKEN과 PUBLIC_ORIGIN을 설정하고 `python3 tests/voice.py sample.pcm` 또는 `python3 tests/voice.py sample.pcm live`을 실행하면 실제 API를 호출합니다. 짧은 무음 여백의 16kHz 모노 PCM16 LE 파일을 사용하세요. 이 시험은 전사 내용을 터미널에 출력합니다.

회귀 테스트에는 앞뒤 여백을 짧게 다듬은 두 PCM 파일과 Python 3.11 이상을 사용합니다. 예를 들어 첫 파일에 “김치찌개 두 개랑”, 둘째에 “된장찌개 한 개 포장해 주세요”를 담고 다음 명령을 실행합니다. 발화가 끝나기 전에 응답·주문·조회가 발생하거나 메뉴가 누락되면 실패합니다. 실제 모델 사용료가 발생합니다.

```sh
python3 tests/turns.py before.pcm after.pcm --pause-ms 1850 --expect '김치찌개 2개' --expect '된장찌개 1개' --expect '포장'
```

서버에서 `docker compose logs --timestamps --since 15m voice`로 지연을 점검합니다. 일반 모드의 stage=standard는 Gemini 요청 시간, stage=tts의 first_ms는 합성 요청에서 첫 음성까지의 시간입니다. stage=live의 response_ms는 최근 음량 기준을 넘은 입력부터 첫 출력 음성까지의 서버 관측값입니다. 잡음과 겹쳐 말하기의 영향을 받습니다. 도구의 elapsed_ms는 프록시 요청 소요 시간입니다. 브라우저 재생 지연은 별도입니다.
