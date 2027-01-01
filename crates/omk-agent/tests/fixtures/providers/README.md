# 모델 서버의 실제 응답

실제 서버의 `POST /v1/chat/completions` 스트림에서 꼴(칸 이름, 조각의 차례)만 남긴 시험 자료다. 글은 지어낸 짧은 글이고, id·시각·지문·모델 이름은 지웠다. 새 자료도 같은 규칙으로 만든다: 키, 계정·조직·요청의 id, 실제 답 글을 남기지 않는다.

| 파일 | 서버 | 본 날 |
|---|---|---|
| `llamacpp-*.sse` | llama.cpp `llama-server` b10964 | 2026-12-27 |
| `ollama-*.sse` | Ollama 0.40.26 | 2026-12-27 |

| `openmake-*` | openmake_llm v1.232.8 뒤의 `dev`. 실제 라우터와 클라이언트를 가짜 모델 서버에 붙여, `X-OpenMake-Raw: 1` 로 받은 바이트 | 2027-01-01 |

아래는 서버의 공개 문서에 실린 본보기 응답이다(2027-01-01 에 봄). 같은 규칙으로 글과 id 를 바꿨다.

| 파일 | 실린 곳 |
|---|---|
| `openai-text.sse` | OpenAI API 명세(`openai-openapi`)의 chat completions 스트림 본보기. `obfuscation` 은 같은 명세의 조각 본보기에서 |
| `openai-tool.json` | 같은 명세의 도구 호출 본보기 |
| `openrouter-text.sse` | OpenRouter 의 Streaming 문서 "The final usage chunk". 문서가 `...` 로 줄인 칸은 같은 쪽의 다른 조각에서 |
| `openrouter-reasoning.json` | OpenRouter 의 API 개요에 실린 실제 출력. 문서가 줄인 사용량은 같은 쪽의 다른 본보기에서 |
| `cut/openrouter-error.sse` | OpenRouter 의 Streaming 문서, 도중에 난 오류 |
| `groq-text.json` | Groq API 문서의 본보기 응답 |

아래는 온전한 본보기를 찾지 못해, 공개된 규격이나 서버의 코드에 적힌 칸으로 만들었다(2027-01-01). 실제 응답을 받으면 바꾼다.

| 파일 | 꼴을 옮긴 곳 |
|---|---|
| `openai-tool.sse` | openai-python 의 `chat_completion_chunk.py`, `completion_usage.py` |
| `vllm-tool.sse`, `cut/vllm-stop*.sse` | vLLM 의 `chat_completion/protocol.py`, `serving.py`. `cut/vllm-stop*.sse` 의 첫 조각은 Reasoning Outputs 문서의 본보기 |
| `openrouter-reasoning.sse` | OpenRouter API 문서의 응답 형 |
| `groq-text.sse` | groq-python 의 `chat_completion_chunk.py` |

`cut/` 는 답이 온전하지 않거나, 온전한지 알 수 없는 본보기다. `vllm-stop.sse` 는 정지 글에, `vllm-stop-token.sse` 는 정지 토큰에 걸린 답이라 글이 거기서 잘렸을 수 있다. vLLM 은 토크나이저의 끝 토큰으로 멈췄을 때만 `stop_reason` 을 비운다(`v1/core/sched/utils.py` 의 `check_stop`).

## 서버마다 다른 것

| | llama.cpp | Ollama |
|---|---|---|
| 첫 조각의 `content` | `null` | 빈 글 |
| 생각 글의 칸 | `reasoning_content` | `reasoning` |
| 도구 호출의 조각 | `index` 는 늘 있고 `id`·이름은 첫 조각에만, 인자는 나뉘어 온다 | 한 조각에 모두 |
| 사용량(`include_usage`) | `choices` 가 빈 마지막 조각 | 같다 |
| 여는 컨텍스트 크기 | `/props` 의 `default_generation_settings.n_ctx` | `/api/ps` 의 `context_length` — 모델이 올라온 뒤에만 |
| 없는 모델 이름 | 200 — 이름을 보지 않고 답한다 | 404 |
| 틀린 요청 | 400 | 400 |
