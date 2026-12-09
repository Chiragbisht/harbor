#!/bin/bash
# Create a throwaway repo + Harbor config for testing. usage: devtools/make-test.sh <test-dir>
T="${1:?test dir}"
mkdir -p "$T/cfg/harbor" "$T/repo"
cd "$T/repo" && git init -q -b main && git config user.email t@t && git config user.name tester
echo hello > a.txt && git add -A && git commit -qm "first commit" && echo "hello world" > a.txt
cat > "$T/cfg/harbor/state.json" <<JSON
{"projects":[{"id":"p1","name":"test-repo","path":"$T/repo","last_account":"main"}],
 "sessions":[{"id":"44444444-4444-4444-8444-444444444444","project_id":"p1","name":"shell","kind":"Shell","account":"main","worktree":null,"last_active":$(date +%s)}],
 "git_panel":true}
JSON
