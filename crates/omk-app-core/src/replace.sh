#!/bin/bash
# macOS 앱 바꿔 넣기 — 앱이 끝난 뒤에도 도는 떨어진 프로세스. 0.7.2 의 순서(옆에 복사 → 바꿔치기 → 실패면 되돌림)와 같다.
# 값은 모두 환경(OMK_*)으로 받는다. 키는 표준 입력으로만 받고 찍지 않는다(set -x·echo 금지).
exec >>"$OMK_LOG" 2>&1
set -u
# 물려받은 같은 이름의 변수가 있으면 넣은 값이 자식의 환경으로 나간다.
unset OMK_KEY
# 0 까지 다 받지 못하면(앱이 쓰다 죽었다) 쓰지 않는다.
IFS= read -r -d '' -t 5 OMK_KEY || OMK_KEY=""

fail() {
  echo "FAIL: $1"
  osascript - "$OMK_UPD_FAIL_TITLE" "$1

$OMK_UPD_LOG: $OMK_LOG" <<'A' || true
on run argv
  display alert (item 1 of argv) message (item 2 of argv) as critical
end run
A
  [ -d "$OMK_APP" ] && open -a "$OMK_APP"
  rm -rf "$OMK_DIR"
  exit 1
}

# 앱이 끝나기를 기다린다(최대 20초) — 도는 앱의 번들을 바꾸지 않는다.
for _ in $(seq 100); do
  kill -0 "$OMK_PID" 2>/dev/null || break
  sleep 0.2
done
sleep 1

# 기다리는 동안 바뀌지 않았는지 마운트 직전에 다시 맞춰 본다.
SUM=$(shasum -a 256 <"$OMK_DMG" | cut -d ' ' -f 1)
if [ -L "$OMK_DMG" ] || [ -L "$OMK_DIR" ] || [ "$SUM" != "$OMK_SHA256" ]; then
  fail "$OMK_UPD_CHECKSUM"
fi

MNT=$(hdiutil attach -nobrowse -readonly "$OMK_DMG" | grep -o '/Volumes/.*' | tail -1)
[ -n "$MNT" ] || fail "$OMK_UPD_MOUNT"
if [ ! -d "$MNT/$OMK_APP_NAME.app" ]; then
  hdiutil detach "$MNT" -quiet
  fail "$OMK_UPD_NO_APP"
fi

STAGE="$OMK_APP.new"
rm -rf "$STAGE"
if ! ditto "$MNT/$OMK_APP_NAME.app" "$STAGE"; then
  rm -rf "$STAGE"
  hdiutil detach "$MNT" -quiet
  fail "$OMK_UPD_COPY"
fi
hdiutil detach "$MNT" -quiet

BACKUP="$OMK_APP.old"
rm -rf "$BACKUP"
if ! mv "$OMK_APP" "$BACKUP"; then
  rm -rf "$STAGE"
  fail "$OMK_UPD_REPLACE"
fi
if ! mv "$STAGE" "$OMK_APP"; then
  mv "$BACKUP" "$OMK_APP"
  fail "$OMK_UPD_ROLLBACK"
fi
rm -rf "$BACKUP"
xattr -dr com.apple.quarantine "$OMK_APP" 2>/dev/null

# 키 넘겨주기 — 이름 있는 파이프는 디스크에 내용을 쓰지 않는다. 새 앱이 열 때까지 기다리고 30초 뒤엔 끄고 지운다.
if [ -n "$OMK_KEY" ] && mkdir -p "$(dirname "$OMK_KH")" && rm -f "$OMK_KH" && mkfifo -m 600 "$OMK_KH"; then
  ( printf '%s' "$OMK_KEY" > "$OMK_KH" ) 2>/dev/null &
  WRITER=$!
  ( sleep 30; kill "$WRITER" 2>/dev/null; rm -f "$OMK_KH" ) >/dev/null 2>&1 &
fi
OMK_KEY=""

open -a "$OMK_APP" || fail "$OMK_UPD_REOPEN"
echo "OK: updated $OMK_APP"
rm -rf "$OMK_DIR"
