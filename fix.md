# pi-oven 수정 및 개선 기록

전체 소스 코드 분석 후 반영한 버그 수정·보안 강화·UX 개선 및 신규 기능 내역입니다.

---

## 1. 실사용 핵심 버그 수정

### 오탐 "작업 완료" 브라우저 알림 수정
- **대상**: `web/src/lib/chat.svelte.ts`, `web/src/lib/subagents.svelte.ts`
- **내용**:
  - `agent_settled`에서 실제로 실행 중이던 라이브 턴(`wasRunning && !#replaying`)이 끝났고, 진행 중인 백그라운드 작업(`bg.running`), 서브에이전트(`sa.running`), 100h 재시도(`long`), Zero-Waste 대기(`resume`)가 모두 없을 때만 완료 알림 발송.
  - `background-tasks`가 `running: 0`이 되었을 때는 800ms 유예 후 에이전트가 결과를 이어 처리(`agent_start`)하지 않았을 때만 완료 알림 발송.

### 로컬 제공자(예: `ink80`)에서 다른 구독 한도를 보고 대기하던 문제 수정
- **대상**: `src/runtime.rs`
- **내용**:
  - `get_state` 응답을 최초 1회만 읽던 조건 제거 → `get_state`, `cycle_model`, `set_model`(`model_chosen`/`model_answered`), `spawn` 초기 인자 모든 경로에서 `last_model`과 `reply_provider`를 실제 모델로 항상 동기화.
  - 다른 제공자 모델로 전환 시 이전 제공자의 Zero-Waste 대기(`wait_for`/`resume`)를 즉시 해제(`clear_mismatched_wait`).

### 모바일 백그라운드 복귀 시 느린 재연결 개선
- **대상**: `web/src/lib/connection.svelte.ts`, `web/src/lib/app.svelte.ts`, `web/src/lib/api.ts`
- **내용**:
  - 백그라운드 체류 시간(`awayMs`) 추적: 15초 이상 자리를 비웠거나 `CONNECTING` 상태에 멈춘 소켓은 프로브 없이 즉시 교체(`#replace`), 짧은 복귀는 1.2초 빠른 프로브(`WAKE_PROBE_TIMEOUT`) 적용.
  - `api.ticket()` 타임아웃을 15초(`BG`)에서 4초로 단축해 죽은 모바일 TCP keep-alive 풀에서 빠르게 탈출.
  - SSE(`wakeEvents`)는 5초 이상 백그라운드 복귀 또는 18초 무응답 시 즉시 재연결.
  - 복귀 시 **현재 보고 있는 세션을 최우선**으로 즉시 재연결하고 나머지 백그라운드 세션은 150ms 간격으로 분산 처리.

---

## 2. 프론트엔드 버그 · 반응성 · 쇼케이스 수정

- **무한 Git 폴링 수정** (`web/src/components/GitTab.svelte`): `$effect`에서 `load()`를 `untrack()`으로 호출해 `loading` 상태 변화로 인한 무한 `GET /api/git` 루프 제거.
- **폴더 선택기 크래시 수정** (`web/src/components/FolderPicker.svelte`): `!dlg.open` 가드 및 `untrack()` 적용으로 "숨김 파일 보기" 토글 시 `InvalidStateError` 해결.
- **스트리밍·재연결 상태 보강** (`web/src/lib/chat.svelte.ts`, `web/src/lib/app.svelte.ts`):
  - `#openSeq` 도입으로 빠른 WebSocket 재연결 레이스 방지.
  - `#skipTs`를 `message_start`/`load()`/`agent_settled`/`oven_exit`에서 초기화해 영구 드롭 방지.
  - `#loadMeta()`가 3개 요청 모두 성공했을 때만 `#metaLoaded = true` 설정.
  - `App.#replace()` 인덱스 계산을 `filter` 이후로 이동해 엉뚱한 세션 제거·누수 방지.
  - 인증 실패 시 SSE 스트림 즉시 중단(`#stopEvents`) 및 재시도 backoff를 `AbortSignal`로 중단 가능하게 변경, 로그인 성공 시 `app.error = null` 초기화.
- **UI 반응성·생명주기 수정**:
  - `web/src/components/SettingsDialog.svelte`: 잘못 붙어 있던 `small, .rules` 셀렉터를 `small, .note`로 교정.
  - `web/src/components/Thinking.svelte`: rAF 콜백 안에서 `showcase.text(text)`를 최신 값으로 읽도록 수정.
  - `web/src/components/FilesTab.svelte`: `startNew()`에서 `reveal()` 완료 후 입력 중이던 값을 덮어쓰던 레이스 제거.
  - `web/src/components/EditorPane.svelte`: `untrack` 반환값을 `$effect`에서 반환해 `cancelAnimationFrame` 클린업이 동작하도록 수정.
  - `web/src/lib/editor.svelte.ts`: 저장 중 추가 입력 시 `dirty`가 잘못 해제되지 않도록 비교 검증.
  - `web/src/components/BgFlight.svelte`: `saBusy` 예외 체인 고착 방지(`.catch`) 및 `alive` 가드 추가.
  - `web/src/components/BackgroundTasks.svelte`: 중복 폴링 방지 가드 및 `!dlg.open` 체크 추가.
  - `web/src/App.svelte`: 한 틱에 여러 오버레이가 열릴 때 열린 수만큼 `history.pushState` 호출.
- **쇼케이스 프라이버시 & 디자인 토큰 보강**:
  - `web/src/app.css`: `data-priv="user"`(이메일/계정명) 흐림 규칙 추가.
  - `web/src/components/EditorPane.svelte`: CodeMirror 컨테이너(`.cm`)에 `data-priv="files"` 추가.
  - `web/src/components/Sidebar.svelte`, `web/src/components/Header.svelte`: 쇼케이스 모드에서 툴팁에 `"undefined"` 문자열이 노출되던 버그 수정.
  - `web/src/components/Sidebar.svelte`, `web/src/components/PointTab.svelte`, `web/src/components/ComposerMeta.svelte`: 정적 UI의 `--heat` 오용을 `--accent`로 교정.

---

## 3. 백엔드 상태 머신 · 안정성 · 보안 수정

- **Baton Touch & 계정 저장소 무결성** (`src/accounts.rs`, `src/limits.rs`, `src/usage/mod.rs`, `src/runtime.rs`):
  - `peek_cross_target()`과 `cross_target()`을 분리해 `limit_hold()` 조회가 `self.batons`를 오염시켜 크로스 제공자 전환을 막던 버그 수정.
  - `baton_touch()`에서 `self.busy` 재획득 후 `now`와 `just_switched()` 재검증.
  - `try_read_store()` 도입으로 읽기/파싱 오류 시 `pi-oven-accounts.json`을 빈 객체로 덮어쓰지 않도록 보호.
  - `other_free()`가 서버 시작 직후 단일 계정에서 오탐하던 버그 수정.
  - 계정 전환 시 `Limits::replace()`에서 `reached`/`problems` 정리 및 `Usage::reset_gate()`로 새 계정 즉시 폴링 허용.
- **런타임 & WebSocket 안정성** (`src/runtime.rs`, `src/ws.rs`, `src/main.rs`):
  - `close_and_wait()`/`restart()`에서 `RecvError::Lagged` 무시해 `pi` 종료 전 조기 탈출 방지.
  - `long_clock()`에 `self.idle` 확인 추가, 성공 응답 시 `limit_found_at` 초기화, Zero-Waste 꺼짐 상태에서 `stop_retrying()`이 실행되던 버그 수정.
  - `Manager::spawn()`에서 `provider`/`model`/`thinking` CLI 인자 검증 추가.
  - `ws.rs`의 `mine_order` 덱 메모리 누수 방지.
  - Unix `SIGTERM` 우아한 종료(`close_all()`) 처리 추가.
- **보안 강화** (`src/scope.rs`, `src/auth.rs`, `src/selfupdate.rs`, `web/src/lib/markdown.ts`):
  - `scope::allows()`: 존재하지 않는 경로에 대해 가장 깊은 기존 상위 디렉터리를 `canonicalize()`해 심볼릭 링크 우회 차단.
  - `auth.rs`: `--trust-proxy`에서 마지막 `X-Forwarded-For` 헤더 사용, 스냅샷 단조 증가 `version` 도입으로 폐기된 세션이 오래된 비동기 쓰기로 부활하는 레이스 차단.
  - `selfupdate.rs`: 스테이징 폴더 `0o700` 생성, 교체 직전 `symlink_metadata` + SHA-256 재검증, `create_new(true)` + 랜덤 임시파일 사용.
  - `markdown.ts`: `FORBID_ATTR`에 `style`/`background` 추가(CSS `url(...)` 외부 요청 차단) 및 `.code-bar` 바깥 임의 `<button>` 제거.

---

## 4. UX 개선 및 신규 기능

- **파일 탭 실시간 작성 애니메이션 선택 기능 추가** (`web/src/lib/settings.svelte.ts`, `web/src/lib/stream-fx.ts`, `web/src/components/LivePane.svelte`, `web/src/components/SettingsDialog.svelte`, `web/src/locales/{ko,en}.json`):
  - 설정 → 테마에서 메인 채팅과 동일하게 4가지 효과(`튀어오름` / `페이드` / `달궈짐` / `없음`)를 코드 미리보기와 함께 개별 선택 가능(`settings.liveFx`).
  - `LivePane` 작성 중(`composing`) 새로 도착하는 코드 토큰에만 효과를 적용하고, 이미 작성된 파일로 전환할 때는 기존 줄을 시드(`Reveal.seed`)해 새로 쓰이는 부분만 자연스럽게 표시.
- **세션 전환·`/reload` 시 초안·스크롤 유지**: 입력창 텍스트·이미지(`Composer.svelte`), 대화 스크롤 위치(`Transcript.svelte`), Git 커밋 메시지(`GitTab.svelte`)를 `Chat` 인스턴스에 보존.
- **전송 실패 복구 & 자동 압축 대기 표시**: `Composer.svelte` 전송 실패 시 보낸 텍스트·이미지 자동 복구; 자동 압축 중 보낸 메시지는 압축 종료까지 대기 표시 유지.
- **폴더 선택기 직접 경로 반영** (`FolderPicker.svelte`): Enter 없이 직접 입력한 경로로 바로 시작/이동.
- **Zero-Waste 그만두기 개선** (`src/runtime.rs`, `Composer.svelte`): 보류 메시지의 첨부 이미지도 `oven_unheld`로 반환하고 기존 입력창 내용을 덮어쓰지 않고 이어 붙임.
- **일관성 및 소소한 마무리**:
  - `Turn.svelte`: 이미지 포함 유저 메시지의 어시스턴트 "다시 생성" 비활성화 통일, `RestLine` 우클릭 복사 지원.
  - `api.ts`: 로그인 외 일반 API의 HTTP 429에서 로그인 화면으로 이동하지 않도록 수정.
  - `SettingsDialog.svelte` / `AccountsSection.svelte`: 빈 화면에서도 열린 다른 세션의 모델/pi-lens 폴백, pi-lens 재시작을 모든 유휴 세션으로 확대, 한도 도달 계정 버튼 비활성화 통일, Baton Touch 스위치 저장 실패 시 체크박스 원복.
  - `Header.svelte` / `Sidebar.svelte`: 열린 세션도 빈 이름으로 커스텀 이름 초기화 허용, 레일 업데이트 툴팁 빈 콜론 수정.

---

## 5. 레이아웃 및 설정창 개편

- **설정창 탭 재구성 & 레이아웃 개선** (`web/src/components/SettingsDialog.svelte`, `web/src/locales/{ko,en}.json`):
  - 11개 탭을 **8개 탭 + 2개 그룹("이 브라우저" / "서버 전체")**으로 통합: `화면 · 테마`(+언어), `대화 · 입력`(+입력창 아래 표시·서브에이전트·Pin 규칙), `쇼케이스` / `계정 · 한도`(+한도 자동 조회·중복 숨기기), `자동 진행`, `모델`, `연결`, `정보`.
  - 기존 탭 이름(`view`, `composer`, `pins`) 하위 호환 별칭 유지 (`pins`로 진입 시 Pin 규칙 섹션으로 자동 스크롤).
  - 모바일(`<= 720px`)에서 3열 4줄 고정 그리드 대신 **가로 스크롤 1줄 탭 바**로 변경해 본문 공간 확보, 데스크톱 `.tabs`에 `overflow-y: auto` 추가로 짧은 화면 잘림 해결.
  - 서버 설정 API(`longMode`, `resumeSettings`, `autoCompact`, `piCompaction`, `claudeCache`, `lensSettings`, `limitsPoll`)를 해당 탭을 열 때만 지연 호출하도록 변경.
- **우측 인스펙터 개선** (`web/src/components/Inspector.svelte`):
  - `FilesTab`을 최초 진입 후 `hidden`으로 유지해 다른 탭(`정보`/`Git`/`Pin`)을 보고 돌아와도 펼쳐둔 폴더 트리와 스크롤 상태를 보존.
  - `정보` 탭의 세션 사용량 섹션을 한 줄 요약 + 클릭 펼침 카드로 정리(펼침 상태 기억).
  - 활성 탭 밑줄 색을 `--heat`에서 `--accent`로 교정.

---

## 6. 오브(백그라운드 작업 · 서브에이전트) 복귀 비행 누락 수정

- **대상**: `web/src/components/BgFlight.svelte`, `web/src/lib/chat.svelte.ts`, `web/src/lib/subagents.svelte.ts`
- **내용**:
  - `handoff()` / `saHandoff()` 시작 시 `await tick()`을 호출해 알림 말풍선 DOM이 그려진 뒤 목적지 좌표를 계산하도록 수정.
  - 출발 비행 중(`bgLanding` / `sa.landing`)에 작업이 빠르게 끝나도 복귀 비행을 포기하지 않고 출발 비행이 끝난 뒤 이어서 복귀하도록 수정.
  - 백그라운드 작업이 많아 `+N` 스택 원에 접혀 있을 때도 스택 원 위치에서 복귀 오브가 날아가도록 폴백 추가.
  - 서브에이전트 알림이 이미 `items`에 존재할 때 파일 테일링(`#tail`)이 기존 말풍선 `key`를 반환해 대기 중인 칩이 정상 복귀하도록 수정.
