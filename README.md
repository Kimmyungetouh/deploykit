# Deploykit

[Version française](README.fr.md)

Deploykit is a CLI written in Rust that deploys a Git revision to a Docker Compose server. Its wizard adopts the Compose files of a project or generates one from a Dockerfile or an image. The same binary then deploys from a terminal or a CI system and reactivates an earlier release. On request, an AI tool of the machine writes the missing deployment files and explains a failed deployment.

The CLI prints its messages and its help in English. Set `DEPLOYKIT_LANG=fr` to get them in French.

## Install

The server needs Git, a Docker engine that the current user can reach, and a recent Docker Compose plugin with `up --wait` and `config --no-env-resolution`. The binaries run on Linux and macOS, on AMD64 and ARM64. The generation templates are embedded.

One command installs the latest release:

```sh
curl -fsSL https://raw.githubusercontent.com/Kimmyungetouh/deploykit/main/install.sh | sh
```

The script detects the system and the architecture, downloads the matching archive from the [releases page](https://github.com/Kimmyungetouh/deploykit/releases), verifies its SHA-256 checksum and installs the `depkit` command in `~/.local/bin`. It then says whether this directory is missing from `PATH` and whether Git, Docker or the Compose plugin is missing. It does not install them. Options go after `sh -s --`:

```sh
curl -fsSL https://raw.githubusercontent.com/Kimmyungetouh/deploykit/main/install.sh | sh -s -- --version 0.6.0 --bin-dir /usr/local/bin
```

`--version` picks a release instead of the latest one, and `--bin-dir` picks the directory that receives the command.

Once installed, `depkit update` replaces the command with the latest release. It downloads the archive of the platform with `curl`, verifies its SHA-256 checksum, checks that the new command runs, then replaces the file in place. `depkit update 0.4.1` installs a given release, and `depkit update --dry-run` only says which release would be installed. Run it with the account that owns the installation directory.

Each `vX.Y.Z` tag publishes the archives and their checksums. To install without piping a script into a shell, download the archive of your platform, verify it, extract it and run the installer it contains.

```sh
# Example for a Linux x86-64 server
version=0.6.0
base="https://github.com/Kimmyungetouh/deploykit/releases/download/v$version"
curl -fsSLO "$base/deploykit_${version}_linux_amd64.tar.gz"
curl -fsSLO "$base/deploykit_${version}_linux_amd64.tar.gz.sha256"
sha256sum -c "deploykit_${version}_linux_amd64.tar.gz.sha256"
mkdir -p deploykit-release
tar -xzf "deploykit_${version}_linux_amd64.tar.gz" -C deploykit-release
./deploykit-release/install.sh
"$HOME/.local/bin/depkit" --version
```

From a clone of the sources, `./install.sh` uses a local archive of `dist/` or compiles the project with Cargo and Rust 1.89 or later. You can also use `cargo install --locked --path .` or produce `bin/depkit` with `make build`.

## Try it with a standalone project

From the directory of the kit or of the extracted archive, copy the Dockerfile of the small HTTP application to a new directory and create the page it serves.

```sh
demo=$(mktemp -d)
cp examples/hello/Dockerfile "$demo/"
cd "$demo"
echo '<h1>Hello from Deploykit</h1>' >index.html
git init
depkit init --yes
depkit check
git add Dockerfile index.html compose.yaml deploykit.toml .env.example .gitignore .dockerignore
git commit -m "First site"
depkit deploy --env demo
curl -fsS http://127.0.0.1:8080/
```

After you change and commit `index.html`, run `depkit deploy --env demo` then `depkit rollback --env demo`. `DEPLOYKIT_HOST_PORT` selects another port on the host. Keep this setting in the local `.env` of the clone for the next commands.

## Initialize a project

In the repository of the application, `depkit init` opens the wizard. It finds the Compose files at the root and in `deploy/`. For each build context, it looks for language manifests and for the dependencies of Django, Loco, Phoenix, Ruby on Rails, Laravel or Next.js. The proposal lists the services it found. A project with a single Dockerfile can generate a web service, a worker, a migration task and, on request, a PostgreSQL service with a volume and a health check as well as an HTTPS proxy. Without a Dockerfile, give the image to run.

The generated files are shown before they are written. An existing Compose file remains editable with the usual tools. For a reproducible setup in CI, give the answers to `init --yes`.

```sh
depkit init --yes --image nginx:stable --port 80
```

For an application whose Dockerfile defines the web process and whose image provides the `bin/worker` and `bin/migrate` commands, the equivalent with tasks is available.

```sh
depkit init --yes --dockerfile Dockerfile --port 8000 \
  --worker-command '["bin/worker"]' --migration-command '["bin/migrate"]' --postgres
```

The commands are arrays of Docker arguments. `.env.example` describes the local entries. For PostgreSQL, set `POSTGRES_PASSWORD` in `.env` before `check`. The application containers receive the `PGHOST`, `PGUSER`, `PGDATABASE` and `PGPASSWORD` variables. If the framework reads a URL, set it in its environment too. The web port is published on the loopback interface by default.

### Generate the files with an AI tool

`depkit init --ai` asks an AI tool installed on the machine to write what the project lacks: usually a `Dockerfile`, a `.dockerignore`, a Compose file with a health check, `deploykit.toml` and `.env.example`. It also works for a project that has no deployment file at all. This option requires Deploykit 0.6.0 or later.

```sh
depkit init --ai
depkit init --ai codex --postgres --domain app.example.com
DEPLOYKIT_AI_MODEL=qwen3:14b depkit init --ai ollama
```

Deploykit calls Claude Code (`claude`), Codex (`codex`) or Ollama, with the account or the models already set up for them. It stores no key. `--ai` takes the name of the tool. Without a name, `DEPLOYKIT_AI` chooses it, then the first tool installed, in that order. `DEPLOYKIT_AI_MODEL` names the model. Ollama needs it when it has several models and no terminal to ask in, and `OLLAMA_HOST` gives the address of a server other than the local one. The other options of `init`, such as `--postgres`, `--domain` or `--port`, become requests to the tool. In a terminal, the wizard also asks for instructions in your own words.

The tool receives the names of the files of the repository and the content of the manifests, the Dockerfiles, the Compose files and `.env.example`, with the beginning of the README and of a few source files that show how the application starts. The command prints this list before it asks. The local `.env` files are never sent: the tool only learns the names of their variables. `depkit init --ai --dry-run` shows what would be sent and contacts no tool.

The tool only returns text. It runs without the right to write files or to run commands, and Deploykit writes the files itself once the proposal passes these checks.

- Each path stays inside the project and is neither a `.env` file nor under `.git`.
- An existing file is replaced only if it is a deployment file that was sent in full. The source of the application is read only.
- `deploykit.toml` is valid, `docker compose config` accepts the Compose files, and each Dockerfile that a build names is present.

A refused proposal goes back to the tool with the reason, three times at most. The accepted files are then listed, shown on request, and written after you confirm. `--yes` writes them without asking.

These checks do not build the image: read the files, then deploy. The quality depends on the model, and a small local model often gives no usable proposal. The command then stops without writing anything.

When the project already has its `deploykit.toml`, `depkit init --ai` reviews the deployment files instead of creating them. This requires Deploykit 0.6.1 or later. The tool receives the current configuration and proposes only the changes that fix a problem or fill a gap, such as a service without a health check or a migration that is not declared. The options and your instructions become requests, for example `depkit init --ai --postgres` to add a database. Each replaced file is shown as a difference before it is written, and a review that finds nothing writes nothing. Without `--ai`, `init` refuses a project that is already configured.

### Phoenix and Ruby on Rails

Deploykit recognizes Phoenix by the `:phoenix` dependency of `mix.exs` and Rails by the `rails` gem of `Gemfile`. For a new Compose file, the internal port follows `--port`, then the first TCP port declared by `EXPOSE`, then the default of the framework (4000 for Phoenix and 3000 for Rails). The web command comes from the Dockerfile or the image.

For a Phoenix release with Ecto, `mix phx.gen.release --docker` provides a Dockerfile and a migration script. If the image contains this script in its working directory, declare it as a one-off task. Set in `.env` the variables that `config/runtime.exs` expects, usually `SECRET_KEY_BASE`, `PHX_HOST` and `DATABASE_URL` for an application with PostgreSQL. [Phoenix documentation](https://phoenix.hexdocs.pm/releases.html)

```sh
depkit init --yes --postgres --migration-command '["bin/migrate"]'
```

For Rails, `depkit init --yes` can reuse the production Dockerfile that Rails generates. Recent Dockerfiles can declare port 80 and prepare the database in their entrypoint script. If your image expects a separate preparation and provides `bin/rails`, use `--migration-command '["bin/rails","db:prepare"]'`. Set in `.env` the variables your application expects, for example `RAILS_MASTER_KEY` if it uses encrypted credentials. With SQLite, mount a persistent volume on the database directory named in `config/database.yml`. [Rails guide](https://guides.rubyonrails.org/getting_started.html)

If Deploykit creates the PostgreSQL service, use the `db` host name in `DATABASE_URL` and match the credentials with the `POSTGRES_*` values of `.env`. Declare a migration and a worker only if the image provides the matching commands.

### Laravel and Next.js

Deploykit recognizes Laravel by the `laravel/framework` package of `composer.json` and Next.js by the `next` dependency of `package.json`. Without `--port` or `EXPOSE`, the internal port is 8000 for Laravel and 3000 for Next.js. For Laravel, the usual migration is declared with `--migration-command '["php","artisan","migrate","--force"]'`. Set in `.env` the variables that `config/*.php` reads, for example `APP_KEY`, `APP_URL` and the `DB_*` variables. The `.env` file at the root is used for Compose interpolation and its values are passed to the containers as environment variables.

### Serve a domain over HTTPS

`--domain` adds a [Caddy](https://caddyserver.com/) proxy to the generated Compose file. Caddy obtains and renews the certificate of the domain, then forwards the requests to the web service.

```sh
depkit init --yes --domain app.example.com
```

The domain name must point to the server, and ports 80 and 443 must be reachable from the Internet. The certificates are kept in the `caddy_data` volume. `DEPLOYKIT_DOMAIN`, `DEPLOYKIT_HTTP_PORT` and `DEPLOYKIT_HTTPS_PORT` change the domain and the published ports in the `.env` of each environment. With `localhost`, Caddy uses a certificate from its local authority. Only one proxy can hold ports 80 and 443 of a host: for several environments on the same server, assign other ports or share a proxy managed outside Deploykit.

### Adopt an existing Compose file

```sh
depkit init --yes --compose deploy/compose.yaml \
  --env-file deploy/.env --runtime-path deploy/app.env \
  --build-service web --dockerfile deploy/Dockerfile --migrate-service migrate
```

This example matches a project whose `web` service references an image that an external script built until now. `--build-service` adds a separate build override file. Its context is the root of the repository. The services that reference the same image use the same build. For an image provided by a registry, keep the existing reference.

Repeat `--compose` for a second file. A file that only one system needs, for example a Linux network override, goes in `compose_files_linux`, described below. The paths in these files follow the Compose rules, relative to the first file. The paths of `deploykit.toml` are relative to the Git root.

### Configure the deployment cycle

```toml
version = 1
compose_files = ["deploy/compose.yaml"]
env_files = ["deploy/.env"]
runtime_paths = ["deploy/app.env", "deploy/backups"]
services = ["web", "worker"]
prepare = ["db"]
backup = ["backup"]
migrate = ["web", "bin/app", "db", "migrate"]
wait_seconds = 180
task_timeout_seconds = 900
```

This example assumes that `web`, `worker`, `db` and `backup` are in the Compose file of the project. The `prepare`, `backup` and `migrate` sections are optional. The task arrays name the service to run first, then the optional arguments that replace its command. The backup task decides which data to export and writes to a persistent location.

`services` selects the services to start. By default, Deploykit chooses the services without profiles and leaves out the dedicated backup and migration tasks. The Compose dependencies of these services are included. `prepare` starts, for example, a database that a first migration needs. One-off tasks run with `run --rm --no-deps`.

`wait_seconds` limits the wait for the health checks. `task_timeout_seconds` limits the duration of each backup or migration task, between 1 and 86400 seconds. When the limit is reached, the container of the task is removed and the deployment fails at this step. Without this key, the tasks have no time limit. A configuration that contains this key requires Deploykit 0.4.0 or later.

`env_files` gives the interpolation files of Compose. `runtime_paths` links unversioned files or directories of the clone into each release, for example a secret mounted in a container or a backup directory. Create these paths on the server before the deployment. The `.env` file at the root is also available when it exists. Keep private files in `.gitignore` and out of the build context with `.dockerignore`. For persistent data, prefer a named volume or a host directory that the releases share explicitly.

`compose_files_linux` and `compose_files_macos` list Compose files that are added after `compose_files` on a host of that system. A typical use is a Linux file that gives the containers the network of the host, to reach a database on its loopback address, while Docker Desktop on macOS keeps the bridge network. A configuration that contains one of these keys requires Deploykit 0.5.0 or later.

```toml
compose_files = ["docker-compose.yml"]
compose_files_linux = ["deploy/compose.linux.yml"]
```

`deploykit.toml` is normally committed with the project, so that each release keeps the configuration of its commit. If the deployed commit does not contain it, Deploykit uses the file of the clone and keeps a copy with the release, which a rollback reads again.

## Operate an environment

Running `depkit` in a terminal opens the menu. The direct commands also run without interaction.

| Command | Effect |
| --- | --- |
| `depkit check` | Validates the configuration of the working directory and the service names. |
| `depkit env [name] [--project name]` | Shows the environment of this clone, or remembers one for the next commands. `--project` chooses the name of the Compose project. |
| `depkit deploy [revision]` | Builds or pulls the images of a Git revision, then starts the release. The default is `HEAD`, the commit of the clone. A branch name designates the branch of `origin`, fetched first. |
| `depkit status` | Shows the Compose project, the last healthy release, the previous one, the current or interrupted attempt and the containers. |
| `depkit logs [-f] [service]` | Shows the latest logs. `-f` follows new entries. |
| `depkit diagnose [file] [--ai tool]` | Asks an AI tool why the deployment fails and how to fix it. |
| `depkit releases` | Lists the recorded healthy releases, most recent first, with their deployment date. |
| `depkit rollback [release]` | Restores the previous application release, or the last healthy release after a failed attempt or a stop. With an argument, reactivates the named release. |
| `depkit prune [--keep N]` | Deletes the directories and the images of the releases beyond the N most recent ones, 5 by default. |
| `depkit down` | Stops the environment and removes its containers and networks. The volumes, the images and the releases remain. |
| `depkit compose <arguments>` | Runs a Docker Compose command with the files and the images of the active release. |
| `depkit update [version]` | Replaces the `depkit` command with the latest published release, or with the given one. Works from any directory. |

`depkit env prod` makes `prod` the environment of the clone: the next commands use it without an option. `--env preprod` or `DEPLOYKIT_ENV=preprod` chooses another environment for one command. Without any of them, the environment is `local`. The choice is kept in the local Git configuration of the clone, under `deploykit.env`. One clone per environment gives each its own secrets, ports and database.

`depkit deploy main` fetches `origin` and deploys `origin/main`, because the local branches of a server are often behind. `depkit deploy` without an argument deploys the commit of the clone. If the fetch fails, Deploykit warns and uses the references it already has.

### Take over a stack that already runs

The name of the Compose project depends on the path of the clone and on the environment name, so two clones never share a project. A stack that was started with `docker compose` or with another script has a name of its own, and Compose prefixes its named volumes with this name. To continue with the same containers, volumes and ports, give this name to the environment of the clone.

```sh
docker compose ls                 # name of the running project, for example shop
depkit env prod --project shop
depkit deploy
```

The first deployment replaces the containers of the project in place and keeps its volumes. Deploykit cannot return to the version that ran before this first deployment, so keep the former script until the new release is validated.

A chosen project name belongs to one clone. Another clone that asks for the same name is refused while the first one exists. To give another name to an environment that runs, stop it first with `depkit down`. `git config --unset deploykit.project` returns to the derived name.

### Run a Compose command

`depkit compose` passes its arguments to `docker compose` with the project name, the Compose files and the images of the last healthy release. Before the first deployment, it uses the files of the clone.

```sh
depkit compose ps
depkit compose run --rm web bin/app task users:create
depkit compose exec web sh
```

The `--env` and `--dry-run` options go before `compose`. Use `deploy`, `rollback` and `down` to change what runs: Deploykit does not record an `up` or a `down` given this way.

### Diagnose a failure with an AI tool

```sh
depkit diagnose
depkit diagnose deploy.log --ai claude
```

`depkit diagnose` gathers what explains a failed deployment, then asks the tool for the cause and the fix. It sends the step where the attempt stopped and the error that Deploykit reported, the refusal of `docker compose config` if there is one, and for each container its state, its exit code, the error of the Docker engine, its health probe, its network mode, its published ports and its last log lines. It adds the files of the project as `init --ai` does. When the attempt stopped while building, Deploykit runs the build again to read its error. A file given as argument adds the output of a command that you kept, and a hyphen reads the standard input. This command requires Deploykit 0.6.0 or later, and the tool is chosen as for `init --ai`.

Before anything is sent, the values of the local `.env` files that look like secrets are replaced by the name of their variable: those of a variable whose name contains a word such as `KEY`, `TOKEN`, `SECRET` or `PASSWORD`, the long generated values and the passwords of URLs. Addresses and ports are kept, because a network failure cannot be understood without them. Logs can hold other private data: `depkit diagnose --dry-run` lists what would be sent.

The answer gives the cause, the evidence and the steps to follow. When the fix changes deployment files, Deploykit shows the differences and writes them after you confirm in a terminal. Commit them, then deploy again. When no deployment failed and every container runs, the command asks nothing.

### Return to a release, prune, stop

`depkit releases` shows the identifier, the commit and the date of each release. `depkit rollback <release>` accepts this identifier or the beginning of the commit, with at least four characters. If several releases share this commit, the most recent one is chosen. The replaced release becomes the previous release.

`depkit prune --keep N` keeps the N most recent releases as well as the active release, the previous one and the target of an attempt that is not validated. It deletes the other release directories, including those of failed attempts, and the matching image references. An image that a container still uses is reported and kept. A deleted release cannot be reactivated.

`depkit down` stops the environment without touching the volumes. Afterwards, `depkit rollback` restarts the last healthy release and `depkit deploy` starts a revision. After the failure of a very first deployment, `down` removes the containers of the attempt.

### Deploy from CI

Deploykit runs on the server. A CI job connects to it over SSH and deploys the commit it has just validated. Deploykit fetches `origin` before it resolves this commit.

```sh
ssh deploy@server "cd /srv/app && depkit --env production deploy $GITHUB_SHA"
```

`examples/ci/github-actions.yml` contains a complete GitHub Actions workflow with the SSH key and the verification of the server fingerprint. The account used on the server must be able to read the remote repository, for example with a deploy key.

### Simulate an operation

The `--dry-run` option goes before or after the subcommand. In a terminal, `depkit --dry-run` opens the menu in simulation mode for the deployment, the rollback, the pruning, the stop and the initialization that is offered when the configuration is missing.

```sh
depkit deploy --dry-run
depkit deploy --dry-run my-branch
depkit --env preprod rollback --dry-run
depkit init --dry-run
```

`deploy --dry-run [revision]` prepares a temporary copy of the chosen Git commit, `HEAD` by default, and uses the declared local paths to validate the Compose model and to show the planned steps. A simulation fetches nothing: a branch name designates the branch of `origin` as it was last fetched. `rollback --dry-run` reads the state of the environment without writing to select the requested release, the previous release, or the last healthy release after a failed attempt or a stop, then checks the recorded files of this release. The Compose plugin loads the target model for these two operations. The preparation of the images, their verification with the Docker engine, the tasks and the health checks of the containers happen during the real run.

The simulated deployment reads the versioned blobs without running the checkout filters of Git. The configuration files must be usable as they are versioned. The other files managed by Git LFS can remain pointers during the simulation.

`init --dry-run` checks for collisions and shows the names of the proposed files. The Compose plugin is used to examine an existing Compose file. In a terminal, the wizard asks the configuration questions unless `--yes` is given, then ends after the preview. Without a terminal, it applies the given choices and the defaults of `--yes`. If several Compose files are detected, give `--compose`. Without a Compose file or a Dockerfile, give `--image`. With `--ai`, the simulation lists what the tool would receive and contacts none; `diagnose --dry-run` does the same.

`prune --dry-run` lists the releases that would be deleted and `down --dry-run` describes the stop. These two simulations read the recorded state without querying the Docker engine.

With `--dry-run`, `check`, `status`, `releases` and `logs` perform their usual read, including the follow mode of `logs -f`.

## Releases, failures and data

Each deployment keeps a copy of the tracked files at the requested commit. The images involved, including those shared by several services, receive local tags that belong to the attempt. The kit also records their Docker identifiers. The steps follow this order.

1. Validate the Compose model of the revision and prepare its images.
2. Start the dependencies listed in `prepare` and wait for them.
3. Run the backup, then the migration, if they are configured.
4. Start the services and wait for `docker compose up --wait`.
5. Record the release as active once this wait succeeds.

Add a `HEALTHCHECK` to the image or a `healthcheck` to the service to verify that the application really answers. For a service without a probe, Compose checks that it runs. During a partial switch, `status` keeps the last healthy release and shows the attempted step. After a failure, `rollback` applies the images and the Compose file of that release again. The migrations stay applied and the local secrets keep their current values. Restoring data belongs to the procedure of the project.

The releases and the deployment lock live in `$XDG_STATE_HOME/deploykit`, `~/.local/state/deploykit` by default. Use the same account and the same Docker engine for every operation on an environment. The images and the release directories stay on the host until `depkit prune`, which always preserves the active and previous releases. Run this cleanup regularly, for example after each successful deployment. Deploykit targets one host and one image platform per environment. The sources to build must be in the Git tree of the project, including the build dependencies. Git submodules need a specific preparation beforehand.

## Verify and distribute

```sh
make test
make smoke
make dist
```

`make smoke` uses a local Docker engine to test two commits, the HTTP service, the logs, the rollback, the recovery after a migration or health failure, the history, the stop, the pruning, the task time limit and the HTTPS proxy. The test uses its own clone and its own Compose project. To test an upgrade, pass the old binary as the second argument of `./tests/smoke.sh ./bin/depkit`.

On macOS, `make dist` produces the four Linux and macOS archives with their SHA-256 checksums in `dist/`. On Linux, it produces the two Linux archives. Install the standard libraries of the targets you want with `rustup target add`. The Linux targets are `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`. The macOS targets are `x86_64-apple-darwin` and `aarch64-apple-darwin` and use the SDK of the Apple developer tools. To build a single archive, for example, run `./scripts/package.sh aarch64-unknown-linux-musl`.

The version is written only in `Cargo.toml`. To publish, update this version, then push the matching tag, for example `v0.4.0`. The `.github/workflows/release.yml` workflow checks that the tag matches the version, runs the tests, builds the four archives and attaches them to a GitHub release with their checksums.

Deploykit is distributed under the MIT license. The notices of the dependencies are in `NOTICE`.
