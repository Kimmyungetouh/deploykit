#!/usr/bin/env bash
# Isolated Docker integration test. Run with an already built CLI, e.g.
# tests/smoke.sh "$PWD/bin/depkit" [previous-release-binary].
set -euo pipefail
kit=$(cd "$(dirname "$1")" && pwd -P)/$(basename "$1")
first="$kit"
if [[ $# -eq 2 ]]; then
    first=$(cd "$(dirname "$2")" && pwd -P)/$(basename "$2")
fi
source_dir=$(cd "$(dirname "$0")/../examples/hello" && pwd -P)
work=$(mktemp -d)
work=$(cd "$work" && pwd -P)
project=""
proxied=""
export XDG_STATE_HOME="$work/state" DEPLOYKIT_ENV=smoke DEPLOYKIT_HOST_PORT=0
# The assertions read the English messages.
unset DEPLOYKIT_LANG
cleanup() {
    local name
    for name in "$project" "$proxied"; do
        [[ -n "$name" ]] || continue
        docker ps -aq --filter "label=com.docker.compose.project=$name" |
            while IFS= read -r id; do [[ -z "$id" ]] || docker rm -f "$id" >/dev/null; done
        docker network ls -q --filter "label=com.docker.compose.project=$name" |
            while IFS= read -r id; do [[ -z "$id" ]] || docker network rm "$id" >/dev/null; done
        docker volume ls -q --filter "label=com.docker.compose.project=$name" |
            while IFS= read -r id; do [[ -z "$id" ]] || docker volume rm "$id" >/dev/null; done
        docker image ls --filter "reference=deploykit/$name:*" --format '{{.Repository}}:{{.Tag}}' |
            while IFS= read -r tag; do [[ -z "$tag" ]] || docker image rm "$tag" >/dev/null; done
    done
    rm -rf -- "$work"
}
trap cleanup EXIT
mkdir "$work/site"
# The page that the Dockerfile serves is written before each commit.
cp "$source_dir/Dockerfile" "$work/site/"
cd "$work/site"
git -c init.defaultBranch=main init -q
git config user.name "Deploykit test"
git config user.email "test@example.invalid"
git config commit.gpgsign false
git config core.hooksPath /dev/null
commit() { git add Dockerfile index.html compose.yaml deploykit.toml .env.example .gitignore .dockerignore; git commit -qm "$1"; }
expect_web() {
    local cid port
    cid=$(docker ps -q --filter "label=com.docker.compose.project=$project" --filter 'label=com.docker.compose.service=web')
    port=$(docker inspect --format '{{(index (index .NetworkSettings.Ports "8080/tcp") 0).HostPort}}' "$cid")
    [[ "$(curl --noproxy '*' -fsS "http://127.0.0.1:$port/")" == "$1" ]]
}
web_image() {
    local cid
    cid=$(docker ps -q --filter "label=com.docker.compose.project=$project" --filter 'label=com.docker.compose.service=web')
    docker inspect --format '{{.Image}}' "$cid"
}
expect_failure() {
    if "$kit" deploy; then echo "the deployment should have failed" >&2; exit 1; fi
}
"$first" init --yes --worker-command '["sh","-c","echo worker-ready && sleep 7200"]' \
    --migration-command '["sh","-c","! grep -q BLOCK /www/index.html"]'
"$kit" check
project=$("$kit" status | awk '/^Compose project: /{print $NF}')
[[ "$project" == site-smoke-* ]]
echo one >index.html
commit one
one=$(git rev-parse HEAD)
echo uncommitted >index.html
DOCKER_HOST="unix://$work/no-docker.sock" DOCKER_CONTEXT= "$kit" deploy "$one" --dry-run
[[ ! -e "$XDG_STATE_HOME" ]]
"$first" deploy "$one"
expect_web one
[[ "$("$kit" logs worker)" == *"worker-ready"* ]]
[[ "$("$kit" logs)" == *"worker-ready"* ]]
echo two >index.html
commit two
two=$(git rev-parse HEAD)
"$kit" deploy
expect_web two
image_two=$(web_image)
DOCKER_HOST="unix://$work/no-docker.sock" DOCKER_CONTEXT= "$kit" rollback --dry-run
expect_web two
"$kit" rollback
expect_web one
status=$("$kit" status)
[[ "$status" == *"$one"* && "$status" == *"web"* ]]
echo BLOCK >index.html
commit migration-failure
expect_failure
expect_web one
status=$("$kit" status)
[[ "$status" == *"Unvalidated attempt"* && "$status" == *"migration"* ]]
"$kit" rollback
expect_web one
echo unhealthy >index.html
# A final Dockerfile instruction replaces the original web health check.
echo 'HEALTHCHECK --interval=1s --timeout=1s --retries=1 CMD false' >>Dockerfile
commit failing-health
expect_failure
status=$("$kit" status)
[[ "$status" == *"Last healthy release: $one"* && "$status" == *"Unvalidated attempt"* ]]
"$kit" rollback
expect_web one
# An image-only deployment reuses a local tag and freezes its image ID.
# Retagging the original between two rollbacks must not change the result.
cache_tag="deploykit/$project:cached-input"
docker image tag "$(web_image)" "$cache_tag"
cat >compose.yaml <<EOF
services:
  web:
    image: "$cache_tag"
    ports: ["127.0.0.1::8080"]
EOF
cat >deploykit.toml <<'EOF'
version = 1
compose_files = ["compose.yaml"]
EOF
commit image-only
"$kit" deploy
expect_web one
docker image tag "$image_two" "$cache_tag"
"$kit" rollback
expect_web one
"$kit" rollback
expect_web one
# A recorded release is reactivated by its commit.
containers() { docker ps -aq --filter "label=com.docker.compose.project=$project" "$@"; }
releases=$("$kit" releases)
[[ "$releases" == *"$one"* && "$releases" == *"$two"* && "$releases" == *"active"* ]]
"$kit" rollback "${two:0:12}"
expect_web two
# A stopped environment keeps its releases and restarts the active one.
"$kit" down
[[ -z "$(containers)" ]]
[[ "$("$kit" status)" == *"Environment stopped"* ]]
"$kit" rollback
expect_web two
# Pruning keeps the active and previous releases with their images.
release_dirs() { find "$XDG_STATE_HOME/deploykit/$project/releases" -mindepth 1 -maxdepth 1 | wc -l; }
release_tags() { docker image ls --filter "reference=deploykit/$project:*-*-*" --format '{{.Tag}}' | wc -l; }
[[ "$(release_dirs)" -gt 2 ]]
"$kit" prune --keep 1 --dry-run
[[ "$(release_dirs)" -gt 2 ]]
"$kit" prune --keep 1
[[ "$(release_dirs)" -eq 2 && "$(release_tags)" -eq 2 ]]
[[ "$("$kit" releases)" != *"$one"* ]]
"$kit" rollback
expect_web one
# A task that exceeds its time limit fails and leaves no container behind.
cat >compose.yaml <<EOF
services:
  web:
    image: "$cache_tag"
    ports: ["127.0.0.1::8080"]
  migrate:
    image: "$cache_tag"
    profiles: ["tools"]
    command: ["sleep", "600"]
EOF
cat >deploykit.toml <<'EOF'
version = 1
compose_files = ["compose.yaml"]
migrate = ["migrate"]
task_timeout_seconds = 3
EOF
commit slow-migration
started=$SECONDS
expect_failure
(( SECONDS - started < 60 ))
[[ -z "$(containers --filter 'label=com.docker.compose.service=migrate')" ]]
"$kit" rollback
expect_web one
# A generated Caddy proxy serves the application over HTTPS.
mkdir "$work/proxied"
cp "$source_dir/Dockerfile" "$work/proxied/"
echo proxied >"$work/proxied/index.html"
cd "$work/proxied"
git -c init.defaultBranch=main init -q
git config user.name "Deploykit test"
git config user.email "test@example.invalid"
git config commit.gpgsign false
git config core.hooksPath /dev/null
export DEPLOYKIT_HTTP_PORT=0 DEPLOYKIT_HTTPS_PORT=0
"$kit" init --yes --domain localhost
proxied=$("$kit" status | awk '/^Compose project: /{print $NF}')
[[ "$proxied" == proxied-smoke-* ]]
# After a failed first deployment, no release can be restored and down
# removes the containers of the attempt.
cp Dockerfile "$work/Dockerfile.healthy"
echo 'HEALTHCHECK --interval=1s --timeout=1s --retries=1 CMD false' >>Dockerfile
commit unhealthy-first
expect_failure
if "$kit" rollback; then echo "no release should have been available" >&2; exit 1; fi
[[ -n "$(docker ps -aq --filter "label=com.docker.compose.project=$proxied")" ]]
"$kit" down
[[ -z "$(docker ps -aq --filter "label=com.docker.compose.project=$proxied")" ]]
[[ "$("$kit" status)" != *"Unvalidated attempt"* ]]
cp "$work/Dockerfile.healthy" Dockerfile
commit proxied
"$kit" deploy
caddy=$(docker ps -q --filter "label=com.docker.compose.project=$proxied" --filter 'label=com.docker.compose.service=caddy')
https_port=$(docker inspect --format '{{(index (index .NetworkSettings.Ports "443/tcp") 0).HostPort}}' "$caddy")
served=""
for _ in $(seq 1 30); do
    served=$(curl --noproxy '*' -ksS --resolve "localhost:$https_port:127.0.0.1" "https://localhost:$https_port/" 2>/dev/null || true)
    [[ "$served" != proxied ]] || break
    sleep 1
done
[[ "$served" == proxied ]]
"$kit" down
[[ -z "$(docker ps -aq --filter "label=com.docker.compose.project=$proxied")" ]]
echo "OK: two commits, logs, local image, rollback, recovery after a failure, history, stop, pruning, task time limit and HTTPS proxy."
