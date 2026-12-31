# 모델 서버의 실제 응답

실제 서버의 `POST /v1/chat/completions` 스트림에서 꼴(칸 이름, 조각의 차례)만 남긴 시험 자료다. 글은 지어낸 짧은 글이고, id·시각·지문·모델 이름은 지웠다. 새 자료도 같은 규칙으로 만든다: 키, 계정·조직·요청의 id, 실제 답 글을 남기지 않는다.

| 파일 | 서버 | 본 날 |
|---|---|---|
| `llamacpp-*.sse` | llama.cpp `llama-server` b10964 | 2026-12-27 |
| `ollama-*.sse` | Ollama 0.40.26 | 2026-12-27 |

아래는 실제로 받은 것이 아니다. 공개된 규격이나 서버의 코드에 적힌 칸으로 만들었다(2027-01-01). 실제 응답을 받으면 바꾼다.

| 파일 | 꼴을 옮긴 곳 |
|---|---|
| `openmake-tool.sse` | openmake_llm 의 `openai-compat-raw.ts`(앱이 늘 부르는 길) |
| `openai-tool.sse` | openai-python 의 `chat_completion_chunk.py`, `completion_usage.py` |
| `vllm-tool.sse` | vLLM 의 `chat_completion/protocol.py` 와 그것이 쓰는 형 |
| `openrouter-reasoning.sse` | OpenRouter API 문서의 응답 형 |
| `groq-text.sse` | groq-python 의 `chat_completion_chunk.py` |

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
