# Deploykit

[English version](README.md)

Deploykit est un CLI écrit en Rust qui déploie une révision Git sur un serveur Docker Compose. Son assistant adopte les fichiers Compose d’un projet ou en génère un à partir d’un Dockerfile ou d’une image. Le même binaire permet ensuite de déployer depuis un terminal ou une CI et de réactiver une version précédente. Sur demande, un outil d’IA de la machine écrit les fichiers de déploiement manquants et explique un déploiement en échec.

Le CLI affiche ses messages et son aide en anglais par défaut. Définir `DEPLOYKIT_LANG=fr` pour les obtenir en français.

## Installer

Le serveur doit avoir Git, un moteur Docker accessible à l’utilisateur courant et un plugin Docker Compose récent avec `up --wait` et `config --no-env-resolution`. Les binaires fonctionnent sur Linux et macOS, en AMD64 et ARM64. Les modèles de génération sont embarqués.

Une commande installe la dernière version :

```sh
curl -fsSL https://raw.githubusercontent.com/Kimmyungetouh/deploykit/main/install.sh | sh
```

Le script détecte le système et l’architecture, télécharge l’archive correspondante depuis la [page des releases](https://github.com/Kimmyungetouh/deploykit/releases), vérifie sa somme SHA-256 et installe la commande `depkit` dans `~/.local/bin`. Il signale ensuite si ce dossier manque dans le `PATH` et si Git, Docker ou le plugin Compose sont absents. Il ne les installe pas. Les options se placent après `sh -s --` :

```sh
curl -fsSL https://raw.githubusercontent.com/Kimmyungetouh/deploykit/main/install.sh | sh -s -- --version 0.6.0 --bin-dir /usr/local/bin
```

`--version` choisit une version au lieu de la dernière, et `--bin-dir` choisit le dossier qui reçoit la commande.

Une fois installé, `depkit update` remplace la commande par la dernière version publiée. Il télécharge l’archive de la plateforme avec `curl`, vérifie sa somme SHA-256, contrôle que la nouvelle commande s’exécute, puis remplace le fichier en place. `depkit update 0.4.1` installe une version donnée, et `depkit update --dry-run` indique seulement quelle version serait installée. Le lancer avec le compte propriétaire du dossier d’installation.

Chaque tag `vX.Y.Z` publie les archives et leurs sommes. Pour installer sans passer un script à un shell, télécharger l’archive de sa plateforme, la vérifier, l’extraire et lancer le programme d’installation qu’elle contient.

```sh
# Exemple pour un serveur Linux x86-64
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

Depuis un clone des sources, `./install.sh` utilise une archive locale de `dist/` ou compile le projet avec Cargo et Rust 1.89 ou ultérieur. On peut aussi utiliser `cargo install --locked --path .` ou produire `bin/depkit` avec `make build`.

## Essayer avec un projet indépendant

Depuis le répertoire du kit ou celui de l’archive décompressée, copier le Dockerfile de la petite application HTTP dans un nouveau répertoire et créer la page qu’elle sert.

```sh
demo=$(mktemp -d)
cp examples/hello/Dockerfile "$demo/"
cd "$demo"
echo '<h1>Hello from Deploykit</h1>' >index.html
git init
depkit init --yes
depkit check
git add Dockerfile index.html compose.yaml deploykit.toml .env.example .gitignore .dockerignore
git commit -m "Premier site"
depkit deploy --env demo
curl -fsS http://127.0.0.1:8080/
```

Après avoir modifié et commité `index.html`, lancer `depkit deploy --env demo` puis `depkit rollback --env demo`. `DEPLOYKIT_HOST_PORT` permet de choisir un autre port sur l’hôte. Garder ce réglage dans le `.env` local du clone pour les commandes suivantes.

## Initialiser un projet

Dans le dépôt de l’application, `depkit init` ouvre l’assistant. Il repère les fichiers Compose à la racine et dans `deploy/`. Pour chaque contexte de construction, il cherche les manifestes de langage et les dépendances de Django, Loco, Phoenix, Ruby on Rails, Laravel ou Next.js. La proposition indique les services découverts. Un projet avec un seul Dockerfile peut générer un service web, un worker, une tâche de migration et, si demandé, un PostgreSQL avec volume et contrôle de santé ainsi qu’un proxy HTTPS. En l’absence de Dockerfile, fournir l’image à exécuter.

Les fichiers générés sont présentés avant écriture. Un Compose existant reste éditable avec les outils habituels. Pour une installation reproductible en CI, fournir les réponses à `init --yes`.

```sh
depkit init --yes --image nginx:stable --port 80
```

Pour une application dont le Dockerfile définit le processus web et dont l’image fournit les commandes `bin/worker` et `bin/migrate`, l’équivalent avec tâches est disponible.

```sh
depkit init --yes --dockerfile Dockerfile --port 8000 \
  --worker-command '["bin/worker"]' --migration-command '["bin/migrate"]' --postgres
```

Les commandes sont des tableaux d’arguments Docker. `.env.example` décrit les entrées locales. Pour PostgreSQL, définir `POSTGRES_PASSWORD` dans `.env` avant `check`. Les conteneurs applicatifs reçoivent les variables `PGHOST`, `PGUSER`, `PGDATABASE` et `PGPASSWORD`. Si le framework lit une URL, la renseigner aussi dans son environnement. La publication du port web utilise l’interface de bouclage par défaut.

### Générer les fichiers avec un outil d’IA

`depkit init --ai` demande à un outil d’IA installé sur la machine d’écrire ce qui manque au projet : en général un `Dockerfile`, un `.dockerignore`, un fichier Compose avec un contrôle de santé, `deploykit.toml` et `.env.example`. Cela fonctionne aussi pour un projet qui n’a aucun fichier de déploiement. Cette option exige Deploykit 0.6.0 ou une version ultérieure.

```sh
depkit init --ai
depkit init --ai codex --postgres --domain app.example.com
DEPLOYKIT_AI_MODEL=qwen3:14b depkit init --ai ollama
```

Deploykit appelle Claude Code (`claude`), Codex (`codex`) ou Ollama, avec le compte ou les modèles déjà configurés pour eux. Il ne stocke aucune clé. `--ai` reçoit le nom de l’outil. Sans nom, `DEPLOYKIT_AI` le choisit, puis le premier outil installé, dans cet ordre. `DEPLOYKIT_AI_MODEL` nomme le modèle. Ollama en a besoin quand il possède plusieurs modèles et qu’aucun terminal ne permet de demander, et `OLLAMA_HOST` donne l’adresse d’un serveur autre que le serveur local. Les autres options d’`init`, comme `--postgres`, `--domain` ou `--port`, deviennent des demandes adressées à l’outil. En terminal, l’assistant demande aussi des consignes libres.

L’outil reçoit le nom des fichiers du dépôt et le contenu des manifestes, des Dockerfiles, des fichiers Compose et de `.env.example`, avec le début du README et de quelques fichiers source qui montrent comment l’application démarre. La commande affiche cette liste avant d’interroger l’outil. Les fichiers `.env` locaux ne sont jamais envoyés : l’outil ne connaît que le nom de leurs variables. `depkit init --ai --dry-run` montre ce qui serait envoyé et ne contacte aucun outil.

L’outil ne renvoie que du texte. Il tourne sans le droit d’écrire des fichiers ni de lancer des commandes, et Deploykit écrit lui-même les fichiers une fois que la proposition passe ces contrôles.

- Chaque chemin reste dans le projet et n’est ni un fichier `.env` ni sous `.git`.
- Un fichier existant n’est remplacé que s’il s’agit d’un fichier de déploiement envoyé en entier. Le code source de l’application est en lecture seule.
- `deploykit.toml` est valide, `docker compose config` accepte les fichiers Compose, et chaque Dockerfile nommé par une construction est présent.

Une proposition refusée retourne à l’outil avec le motif, trois fois au plus. Les fichiers acceptés sont ensuite listés, affichés sur demande, puis écrits après confirmation. `--yes` les écrit sans demander.

Ces contrôles ne construisent pas l’image : relire les fichiers, puis déployer. La qualité dépend du modèle, et un petit modèle local ne donne souvent aucune proposition utilisable. La commande s’arrête alors sans rien écrire.

Quand le projet a déjà son `deploykit.toml`, `depkit init --ai` relit les fichiers de déploiement au lieu de les créer. Cela exige Deploykit 0.6.1 ou une version ultérieure. L’outil reçoit la configuration actuelle et ne propose que les changements qui corrigent un problème ou comblent un manque, comme un service sans contrôle de santé ou une migration non déclarée. Les options et vos consignes deviennent des demandes, par exemple `depkit init --ai --postgres` pour ajouter une base de données. Chaque fichier remplacé est affiché sous forme de différences avant d’être écrit, et une relecture qui ne trouve rien n’écrit rien. Sans `--ai`, `init` refuse un projet déjà configuré.

### Phoenix et Ruby on Rails

Deploykit reconnaît Phoenix par la dépendance `:phoenix` de `mix.exs` et Rails par la gem `rails` de `Gemfile`. Pour un nouveau Compose, le port interne suit `--port`, puis le premier port TCP déclaré par `EXPOSE`, puis le défaut du framework (4000 pour Phoenix et 3000 pour Rails). La commande web provient du Dockerfile ou de l’image.

Pour une release Phoenix avec Ecto, `mix phx.gen.release --docker` fournit un Dockerfile et un script de migration. Si l’image contient ce script dans son répertoire de travail, déclare-le comme tâche ponctuelle. Renseigne dans `.env` les variables attendues par `config/runtime.exs`, généralement `SECRET_KEY_BASE`, `PHX_HOST` et `DATABASE_URL` pour une application avec PostgreSQL. [Documentation Phoenix](https://phoenix.hexdocs.pm/releases.html)

```sh
depkit init --yes --postgres --migration-command '["bin/migrate"]'
```

Pour Rails, `depkit init --yes` peut reprendre le Dockerfile de production généré par Rails. Les Dockerfiles récents peuvent déclarer le port 80 et préparer la base dans leur script d’entrée. Si ton image prévoit une préparation séparée et fournit `bin/rails`, utilise `--migration-command '["bin/rails","db:prepare"]'`. Renseigne dans `.env` les variables attendues par ton application, par exemple `RAILS_MASTER_KEY` si elle utilise les identifiants chiffrés. Avec SQLite, monte un volume persistant sur le dossier de base indiqué par `config/database.yml`. [Guide Rails](https://guides.rubyonrails.org/getting_started.html)

Si Deploykit crée le service PostgreSQL, utilise le nom d’hôte `db` dans `DATABASE_URL` et fais correspondre les identifiants aux valeurs `POSTGRES_*` de `.env`. Déclare une migration et un worker uniquement si l’image fournit les commandes correspondantes.

### Laravel et Next.js

Deploykit reconnaît Laravel par le paquet `laravel/framework` de `composer.json` et Next.js par la dépendance `next` de `package.json`. Sans `--port` ni `EXPOSE`, le port interne est 8000 pour Laravel et 3000 pour Next.js. Pour Laravel, la migration usuelle se déclare avec `--migration-command '["php","artisan","migrate","--force"]'`. Renseigne dans `.env` les variables lues par `config/*.php`, par exemple `APP_KEY`, `APP_URL` et les variables `DB_*`. Le `.env` de la racine sert à l’interpolation de Compose et ses valeurs sont transmises aux conteneurs comme variables d’environnement.

### Servir un domaine en HTTPS

`--domain` ajoute au Compose généré un proxy [Caddy](https://caddyserver.com/) qui obtient et renouvelle le certificat du domaine, puis transmet les requêtes au service web.

```sh
depkit init --yes --domain app.example.com
```

Le nom de domaine doit pointer vers le serveur et les ports 80 et 443 doivent être joignables depuis Internet. Les certificats sont conservés dans le volume `caddy_data`. `DEPLOYKIT_DOMAIN`, `DEPLOYKIT_HTTP_PORT` et `DEPLOYKIT_HTTPS_PORT` permettent de changer le domaine et les ports publiés dans le `.env` de chaque environnement. Avec `localhost`, Caddy utilise un certificat de son autorité locale. Un seul proxy peut occuper les ports 80 et 443 d’un hôte : pour plusieurs environnements sur le même serveur, attribuer d’autres ports ou partager un proxy géré hors de Deploykit.

### Adopter un Compose existant

```sh
depkit init --yes --compose deploy/compose.yaml \
  --env-file deploy/.env --runtime-path deploy/app.env \
  --build-service web --dockerfile deploy/Dockerfile --migrate-service migrate
```

Cet exemple correspond à un projet dont le service `web` référence une image construite jusqu’ici par un script externe. `--build-service` ajoute un fichier de surcharge de construction séparé. Son contexte est la racine du dépôt. Les services qui référencent la même image utilisent la même construction. Pour une image fournie par un registre, il suffit de conserver la référence existante.

Répéter `--compose` pour un second fichier. Un fichier dont un seul système a besoin, par exemple une surcharge réseau Linux, va dans `compose_files_linux`, décrit plus bas. Les chemins dans ces fichiers suivent les règles de Compose, relativement au premier fichier. Les chemins de `deploykit.toml` sont relatifs à la racine Git.

### Configurer le cycle de déploiement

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

Cet exemple suppose que `web`, `worker`, `db` et `backup` figurent dans le Compose du projet. Les sections `prepare`, `backup` et `migrate` sont facultatives. Les tableaux de tâches nomment d’abord le service à exécuter, puis les arguments éventuels qui remplacent sa commande. La tâche de sauvegarde décide quelles données exporter et écrit dans un emplacement persistant.

`services` sélectionne les services à démarrer. Par défaut, Deploykit choisit les services hors profils et écarte les tâches dédiées de sauvegarde et de migration. Les dépendances Compose de ces services sont incluses. `prepare` permet de démarrer par exemple une base nécessaire à une première migration. Les tâches ponctuelles s’exécutent avec `run --rm --no-deps`.

`wait_seconds` borne l’attente des contrôles de santé. `task_timeout_seconds` borne la durée de chaque tâche de sauvegarde ou de migration, entre 1 et 86400 secondes. Au terme du délai, le conteneur de la tâche est supprimé et le déploiement échoue à cette étape. Sans cette clé, les tâches n’ont pas de limite de durée. Une configuration qui contient cette clé demande Deploykit 0.4.0 ou ultérieur.

`env_files` fournit les fichiers d’interpolation de Compose. `runtime_paths` relie à chaque version des fichiers ou dossiers non versionnés du clone, par exemple un secret monté dans un conteneur ou un répertoire de sauvegarde. Créer ces chemins sur le serveur avant le déploiement. Le `.env` de la racine est aussi disponible lorsqu’il existe. Garder les fichiers privés dans le `.gitignore` et hors du contexte de build via le `.dockerignore`. Pour les données persistantes, privilégier un volume nommé ou un dossier hôte explicitement partagé entre versions.

`compose_files_linux` et `compose_files_macos` listent des fichiers Compose ajoutés après `compose_files` sur un hôte de ce système. Un usage courant est un fichier Linux qui donne aux conteneurs le réseau de l’hôte, pour joindre une base sur sa boucle locale, alors que Docker Desktop sur macOS garde le réseau bridge. Une configuration qui contient l’une de ces clés demande Deploykit 0.5.0 ou une version ultérieure.

```toml
compose_files = ["docker-compose.yml"]
compose_files_linux = ["deploy/compose.linux.yml"]
```

`deploykit.toml` est normalement commité avec le projet, pour que chaque version garde la configuration de son commit. Si le commit déployé ne le contient pas, Deploykit utilise le fichier du clone et en garde une copie avec la version, que le retour arrière relit.

## Exploiter un environnement

Lancer `depkit` dans un terminal ouvre le menu. Les commandes directes s’exécutent aussi sans interaction.

| Commande | Effet |
| --- | --- |
| `depkit check` | Valide la configuration du dossier de travail et les noms des services. |
| `depkit env [nom] [--project nom]` | Affiche l’environnement de ce clone, ou en mémorise un pour les commandes suivantes. `--project` choisit le nom du projet Compose. |
| `depkit deploy [révision]` | Construit ou récupère les images d’une révision Git puis démarre la version. La valeur par défaut est `HEAD`, le commit du clone. Un nom de branche désigne la branche d’`origin`, récupérée au préalable. |
| `depkit status` | Affiche le projet Compose, la dernière version saine, la précédente, la tentative en cours ou interrompue et les conteneurs présents. |
| `depkit logs [-f] [service]` | Affiche les derniers journaux. `-f` suit les nouvelles entrées. |
| `depkit diagnose [fichier] [--ai outil]` | Demande à un outil d’IA pourquoi le déploiement échoue et comment le corriger. |
| `depkit releases` | Liste les versions saines enregistrées, de la plus récente à la plus ancienne, avec leur date de déploiement. |
| `depkit rollback [version]` | Rétablit la version applicative précédente, ou la dernière version saine après une tentative inaboutie ou un arrêt. Avec un argument, réactive la version désignée. |
| `depkit prune [--keep N]` | Supprime les dossiers et les images des versions au-delà des N plus récentes, 5 par défaut. |
| `depkit down` | Arrête l’environnement et supprime ses conteneurs et ses réseaux. Les volumes, les images et les versions restent. |
| `depkit compose <arguments>` | Lance une commande Docker Compose avec les fichiers et les images de la version active. |
| `depkit update [version]` | Remplace la commande `depkit` par la dernière version publiée, ou par celle indiquée. Fonctionne depuis n’importe quel dossier. |

`depkit env prod` fait de `prod` l’environnement du clone : les commandes suivantes l’utilisent sans option. `--env preprod` ou `DEPLOYKIT_ENV=preprod` choisit un autre environnement pour une commande. Sans aucun des trois, l’environnement est `local`. Le choix est conservé dans la configuration Git locale du clone, sous `deploykit.env`. Un clone par environnement permet d’attribuer à chacun ses secrets, ses ports et sa base.

`depkit deploy main` récupère `origin` et déploie `origin/main`, car les branches locales d’un serveur sont souvent en retard. `depkit deploy` sans argument déploie le commit du clone. Si la récupération échoue, Deploykit le signale et utilise les références déjà présentes.

### Reprendre une pile qui tourne déjà

Le nom du projet Compose dépend du chemin du clone et du nom d’environnement : deux clones ne partagent donc jamais un projet. Une pile lancée avec `docker compose` ou avec un autre script porte son propre nom, et Compose préfixe ses volumes nommés par ce nom. Pour continuer avec les mêmes conteneurs, volumes et ports, donner ce nom à l’environnement du clone.

```sh
docker compose ls                 # nom du projet qui tourne, par exemple shop
depkit env prod --project shop
depkit deploy
```

Le premier déploiement remplace sur place les conteneurs du projet et garde ses volumes. Deploykit ne peut pas revenir à la version qui tournait avant ce premier déploiement : conserver l’ancien script jusqu’à la validation de la nouvelle version.

Un nom de projet choisi appartient à un seul clone. Un autre clone qui demande le même nom est refusé tant que le premier existe. Pour donner un autre nom à un environnement qui tourne, l’arrêter d’abord avec `depkit down`. `git config --unset deploykit.project` revient au nom dérivé.

### Lancer une commande Compose

`depkit compose` transmet ses arguments à `docker compose` avec le nom du projet, les fichiers Compose et les images de la dernière version saine. Avant le premier déploiement, il utilise les fichiers du clone.

```sh
depkit compose ps
depkit compose run --rm web bin/app task users:create
depkit compose exec web sh
```

Les options `--env` et `--dry-run` se placent avant `compose`. Utiliser `deploy`, `rollback` et `down` pour changer ce qui tourne : Deploykit n’enregistre pas un `up` ou un `down` donné de cette façon.

### Diagnostiquer un échec avec un outil d’IA

```sh
depkit diagnose
depkit diagnose deploy.log --ai claude
```

`depkit diagnose` rassemble ce qui explique un déploiement en échec, puis demande à l’outil la cause et la correction. Il envoie l’étape où la tentative s’est arrêtée et l’erreur rapportée par Deploykit, le refus de `docker compose config` s’il y en a un, et pour chaque conteneur son état, son code de sortie, l’erreur du moteur Docker, son contrôle de santé, son mode réseau, ses ports publiés et ses dernières lignes de journal. Il ajoute les fichiers du projet comme le fait `init --ai`. Quand la tentative s’est arrêtée pendant la construction, Deploykit relance la construction pour lire son erreur. Un fichier donné en argument ajoute la sortie d’une commande que vous avez conservée, et un tiret lit l’entrée standard. Cette commande exige Deploykit 0.6.0 ou une version ultérieure, et l’outil se choisit comme pour `init --ai`.

Avant tout envoi, les valeurs des fichiers `.env` locaux qui ressemblent à des secrets sont remplacées par le nom de leur variable : celles d’une variable dont le nom contient un mot comme `KEY`, `TOKEN`, `SECRET` ou `PASSWORD`, les longues valeurs générées et les mots de passe des URL. Les adresses et les ports sont conservés, car une panne réseau ne se comprend pas sans eux. Les journaux peuvent contenir d’autres données privées : `depkit diagnose --dry-run` liste ce qui serait envoyé.

La réponse donne la cause, les indices et les étapes à suivre. Quand la correction modifie des fichiers de déploiement, Deploykit affiche les différences et les écrit après confirmation dans un terminal. Les versionner, puis déployer de nouveau. Quand aucun déploiement n’a échoué et que tous les conteneurs tournent, la commande ne demande rien.

### Revenir à une version, nettoyer, arrêter

`depkit releases` affiche pour chaque version son identifiant, son commit et sa date. `depkit rollback <version>` accepte cet identifiant ou le début du commit, avec au moins quatre caractères. Si plusieurs versions partagent ce commit, la plus récente est choisie. La version remplacée devient la version précédente.

`depkit prune --keep N` conserve les N versions les plus récentes ainsi que la version active, la précédente et la cible d’une tentative non validée. Il supprime les autres dossiers de versions, y compris ceux des tentatives échouées, et les références d’images correspondantes. Une image encore utilisée par un conteneur est signalée et conservée. Une version supprimée ne peut plus être réactivée.

`depkit down` arrête l’environnement sans toucher aux volumes. Ensuite, `depkit rollback` relance la dernière version saine et `depkit deploy` démarre une révision. Après l’échec d’un tout premier déploiement, `down` retire les conteneurs de la tentative.

### Déployer depuis une CI

Deploykit s’exécute sur le serveur. Une CI s’y connecte en SSH et déploie le commit qu’elle vient de valider. Deploykit récupère `origin` avant de résoudre ce commit.

```sh
ssh deploy@serveur "cd /srv/app && depkit --env production deploy $GITHUB_SHA"
```

`examples/ci/github-actions.yml` contient un workflow GitHub Actions complet avec la clé SSH et la vérification de l’empreinte du serveur. Le compte utilisé sur le serveur doit pouvoir lire le dépôt distant, par exemple avec une clé de déploiement.

### Simuler une opération

L’option `--dry-run` s’utilise avant ou après la sous-commande. Dans un terminal, `depkit --dry-run` ouvre le menu en mode simulation pour le déploiement, le retour arrière, le nettoyage, l’arrêt et l’initialisation proposée quand la configuration est absente.

```sh
depkit deploy --dry-run
depkit deploy --dry-run ma-branche
depkit --env preprod rollback --dry-run
depkit init --dry-run
```

`deploy --dry-run [révision]` prépare une copie temporaire du commit Git choisi, `HEAD` par défaut, et utilise les chemins locaux déclarés pour valider le modèle Compose et afficher les étapes prévues. Une simulation ne récupère rien : un nom de branche désigne la branche d’`origin` telle qu’elle a été récupérée la dernière fois. `rollback --dry-run` consulte l’état de l’environnement en lecture seule pour sélectionner la version demandée, la version précédente, ou la dernière version saine après une tentative inaboutie ou un arrêt, puis vérifie les fichiers enregistrés de cette version. Le plugin Compose charge le modèle cible pour ces deux opérations. La préparation des images, leur vérification auprès du moteur Docker, le lancement des tâches et les contrôles de santé des conteneurs ont lieu lors de l’exécution réelle.

Le déploiement simulé lit les blobs versionnés sans exécuter les filtres de checkout de Git. Les fichiers de configuration doivent être exploitables tels que versionnés. Les autres fichiers gérés par Git LFS peuvent rester sous forme de pointeurs pendant la simulation.

`init --dry-run` vérifie les collisions et affiche les noms des fichiers proposés. Le plugin Compose est utilisé pour examiner un Compose existant. En terminal, l’assistant pose les questions de configuration sauf avec `--yes`, puis termine après l’aperçu. Sans terminal, il applique les choix fournis et les valeurs par défaut de `--yes`. Si plusieurs fichiers Compose sont détectés, préciser `--compose`. Sans Compose ni Dockerfile, fournir `--image`. Avec `--ai`, la simulation liste ce que l’outil recevrait et n’en contacte aucun ; `diagnose --dry-run` fait de même.

`prune --dry-run` liste les versions qui seraient supprimées et `down --dry-run` décrit l’arrêt. Ces deux simulations lisent l’état enregistré sans interroger le moteur Docker.

Avec `--dry-run`, `check`, `status`, `releases` et `logs` effectuent leur consultation habituelle, y compris le suivi avec `logs -f`.

## Versions, échecs et données

Chaque déploiement conserve une copie des fichiers suivis au commit demandé. Les images concernées, y compris celles partagées entre plusieurs services, reçoivent des tags locaux propres à la tentative. Le kit mémorise aussi leurs identifiants Docker. Les étapes s’enchaînent dans cet ordre.

1. Valider le modèle Compose de la révision et préparer ses images.
2. Démarrer les dépendances indiquées dans `prepare` et attendre leur démarrage.
3. Exécuter la sauvegarde puis la migration si elles sont configurées.
4. Démarrer les services et attendre `docker compose up --wait`.
5. Enregistrer la version comme active après la réussite de cette attente.

Ajouter un `HEALTHCHECK` à l’image ou un `healthcheck` au service pour vérifier que l’application répond effectivement. Pour un service dépourvu de sonde, Compose vérifie qu’il tourne. Lors d’une bascule partielle, `status` conserve la dernière version saine et indique l’étape tentée. Après un échec, `rollback` réapplique les images et le Compose de cette version. Les migrations restent appliquées et les secrets locaux gardent leurs valeurs courantes. Une restauration de données relève de la procédure du projet.

Les versions et le verrou de déploiement résident dans `$XDG_STATE_HOME/deploykit`, par défaut `~/.local/state/deploykit`. Utiliser le même compte et le même moteur Docker pour chaque opération sur un environnement. Les images et les répertoires des versions sont conservés sur l’hôte jusqu’à `depkit prune`, qui préserve toujours les versions active et précédente. Lancer ce nettoyage régulièrement, par exemple après chaque déploiement réussi. Deploykit cible un hôte et une plateforme d’image par environnement. Les sources construites doivent être disponibles dans l’arbre Git du projet, y compris les dépendances de build nécessaires. Les sous-modules Git demandent une préparation spécifique en amont.

## Vérifier et distribuer

```sh
make test
make smoke
make dist
```

`make smoke` utilise un moteur Docker local pour tester deux commits, le service HTTP, les journaux, le rollback, la reprise après un échec de migration ou de santé, l’historique, l’arrêt, le nettoyage, le délai des tâches et le proxy HTTPS. Le test utilise son propre clone et son propre projet Compose. Pour tester une mise à niveau, passer l’ancien binaire en second argument à `./tests/smoke.sh ./bin/depkit`.

Sur macOS, `make dist` produit les quatre archives Linux et macOS avec leurs sommes SHA-256 dans `dist/`. Sur Linux, il produit les deux archives Linux. Installer les bibliothèques standard des cibles voulues avec `rustup target add`. Les cibles Linux sont `x86_64-unknown-linux-musl` et `aarch64-unknown-linux-musl`. Les cibles macOS sont `x86_64-apple-darwin` et `aarch64-apple-darwin` et utilisent le SDK des outils de développement Apple. Pour construire une seule archive, par exemple, lancer `./scripts/package.sh aarch64-unknown-linux-musl`.

La version s’écrit uniquement dans `Cargo.toml`. Pour publier, mettre à jour cette version, puis pousser le tag correspondant, par exemple `v0.4.0`. Le workflow `.github/workflows/release.yml` vérifie que le tag correspond à la version, lance les tests, construit les quatre archives et les attache à une release GitHub avec leurs sommes.

Deploykit est distribué sous licence MIT. Les notices des dépendances se trouvent dans `NOTICE`.
