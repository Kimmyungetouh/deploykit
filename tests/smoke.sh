#!/usr/bin/env bash
# Isolated Docker integration test. Run with an already built CLI, e.g.
# tests/smoke.sh "$PWD/bin/deploykit" [previous-release-binary].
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
export XDG_STATE_HOME="$work/state" DEPLOYKIT_ENV=smoke DEPLOYKIT_HOST_PORT=0
cleanup() {
    if [[ -n "$project" ]]; then
        docker ps -aq --filter "label=com.docker.compose.project=$project" |
            while IFS= read -r id; do [[ -z "$id" ]] || docker rm -f "$id" >/dev/null; done
        docker network ls -q --filter "label=com.docker.compose.project=$project" |
            while IFS= read -r id; do [[ -z "$id" ]] || docker network rm "$id" >/dev/null; done
        docker image ls --filter "reference=deploykit/$project:*" --format '{{.Repository}}:{{.Tag}}' |
            while IFS= read -r tag; do [[ -z "$tag" ]] || docker image rm "$tag" >/dev/null; done
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
mkdir "$work/site"
cp "$source_dir/Dockerfile" "$source_dir/index.html" "$work/site/"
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
    if "$kit" deploy; then echo "le déploiement devait échouer" >&2; exit 1; fi
}
"$first" init --yes --worker-command '["sh","-c","echo worker-ready && sleep 7200"]' \
    --migration-command '["sh","-c","! grep -q BLOCK /www/index.html"]'
"$kit" check
project=$("$kit" status | awk '/^Projet Compose : /{print $NF}')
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
[[ "$status" == *"Tentative non validée"* && "$status" == *"migration"* ]]
"$kit" rollback
expect_web one
echo unhealthy >index.html
# A final Dockerfile instruction replaces the original web health check.
echo 'HEALTHCHECK --interval=1s --timeout=1s --retries=1 CMD false' >>Dockerfile
commit failing-health
expect_failure
status=$("$kit" status)
[[ "$status" == *"Dernière version saine : $one"* && "$status" == *"Tentative non validée"* ]]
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
echo "OK : deux commits, journaux, image locale, rollback et reprise après échec de migration ou de santé."
