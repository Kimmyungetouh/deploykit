# Deploykit

Deploykit est un CLI écrit en Rust qui déploie une révision Git sur un serveur Docker Compose. Son assistant adopte les fichiers Compose d’un projet ou en génère un à partir d’un Dockerfile ou d’une image. Le même binaire permet ensuite de déployer depuis un terminal ou une CI et de réactiver une version précédente.

## Installer

Le serveur doit avoir Git, un moteur Docker accessible à l’utilisateur courant et un plugin Docker Compose récent avec `up --wait` et `config --no-env-resolution`. Les binaires fonctionnent sur Linux et macOS, en AMD64 et ARM64. Les modèles de génération sont embarqués.

Depuis l’archive de sa plateforme, vérifier la somme SHA-256 fournie avec l’archive, l’extraire et utiliser le programme d’installation.

```sh
# Exemple pour un serveur Linux x86-64
sha256sum -c deploykit_0.3.0_linux_amd64.tar.gz.sha256
mkdir -p deploykit-release
tar -xzf deploykit_0.3.0_linux_amd64.tar.gz -C deploykit-release
./deploykit-release/install.sh
"$HOME/.local/bin/deploykit" --version
```

Ajouter `$HOME/.local/bin` au `PATH` pour utiliser la commande `deploykit`. L’option `./install.sh --bin-dir ./bin` installe une copie à l’endroit choisi. Depuis les sources, l’installateur utilise une archive locale de `dist/` ou compile le projet avec Cargo et Rust 1.89 ou ultérieur. On peut aussi utiliser `cargo install --locked --path .` ou produire `bin/deploykit` avec `make build`.

## Essayer avec un projet indépendant

Depuis le répertoire du kit ou celui de l’archive décompressée, copier la petite application HTTP dans un nouveau répertoire.

```sh
demo=$(mktemp -d)
cp examples/hello/Dockerfile examples/hello/index.html "$demo/"
cd "$demo"
git init
deploykit init --yes
deploykit check
git add Dockerfile index.html compose.yaml deploykit.toml .env.example .gitignore .dockerignore
git commit -m "Premier site"
deploykit deploy --env demo
curl -fsS http://127.0.0.1:8080/
```

Après avoir modifié et commité `index.html`, lancer `deploykit deploy --env demo` puis `deploykit rollback --env demo`. `DEPLOYKIT_HOST_PORT` permet de choisir un autre port sur l’hôte. Garder ce réglage dans le `.env` local du clone pour les commandes suivantes.

## Initialiser un projet

Dans le dépôt de l’application, `deploykit init` ouvre l’assistant. Il repère les fichiers Compose à la racine et dans `deploy/`. Pour chaque contexte de construction, il cherche les manifestes de langage et les dépendances de Django, Loco, Phoenix ou Ruby on Rails. La proposition indique les services découverts. Un projet avec un seul Dockerfile peut générer un service web, un worker, une tâche de migration et, si demandé, un PostgreSQL avec volume et contrôle de santé. En l’absence de Dockerfile, fournir l’image à exécuter.

Les fichiers générés sont présentés avant écriture. Un Compose existant reste éditable avec les outils habituels. Pour une installation reproductible en CI, fournir les réponses à `init --yes`.

```sh
deploykit init --yes --image nginx:stable --port 80
```

Pour une application dont le Dockerfile définit le processus web et dont l’image fournit les commandes `bin/worker` et `bin/migrate`, l’équivalent avec tâches est disponible.

```sh
deploykit init --yes --dockerfile Dockerfile --port 8000 \
  --worker-command '["bin/worker"]' --migration-command '["bin/migrate"]' --postgres
```

Les commandes sont des tableaux d’arguments Docker. `.env.example` décrit les entrées locales. Pour PostgreSQL, définir `POSTGRES_PASSWORD` dans `.env` avant `check`. Les conteneurs applicatifs reçoivent les variables `PGHOST`, `PGUSER`, `PGDATABASE` et `PGPASSWORD`. Si le framework lit une URL, la renseigner aussi dans son environnement. La publication du port web utilise l’interface de bouclage par défaut.

### Phoenix et Ruby on Rails

Deploykit reconnaît Phoenix par la dépendance `:phoenix` de `mix.exs` et Rails par la gem `rails` de `Gemfile`. Pour un nouveau Compose, le port interne suit `--port`, puis le premier port TCP déclaré par `EXPOSE`, puis le défaut du framework (4000 pour Phoenix et 3000 pour Rails). La commande web provient du Dockerfile ou de l’image.

Pour une release Phoenix avec Ecto, `mix phx.gen.release --docker` fournit un Dockerfile et un script de migration. Si l’image contient ce script dans son répertoire de travail, déclare-le comme tâche ponctuelle. Renseigne dans `.env` les variables attendues par `config/runtime.exs`, généralement `SECRET_KEY_BASE`, `PHX_HOST` et `DATABASE_URL` pour une application avec PostgreSQL. [Documentation Phoenix](https://phoenix.hexdocs.pm/releases.html)

```sh
deploykit init --yes --postgres --migration-command '["bin/migrate"]'
```

Pour Rails, `deploykit init --yes` peut reprendre le Dockerfile de production généré par Rails. Les Dockerfiles récents peuvent déclarer le port 80 et préparer la base dans leur script d’entrée. Si ton image prévoit une préparation séparée et fournit `bin/rails`, utilise `--migration-command '["bin/rails","db:prepare"]'`. Renseigne dans `.env` les variables attendues par ton application, par exemple `RAILS_MASTER_KEY` si elle utilise les identifiants chiffrés. Avec SQLite, monte un volume persistant sur le dossier de base indiqué par `config/database.yml`. [Guide Rails](https://guides.rubyonrails.org/getting_started.html)

Si Deploykit crée le service PostgreSQL, utilise le nom d’hôte `db` dans `DATABASE_URL` et fais correspondre les identifiants aux valeurs `POSTGRES_*` de `.env`. Déclare une migration et un worker uniquement si l’image fournit les commandes correspondantes.

### Adopter un Compose existant

```sh
deploykit init --yes --compose deploy/compose.yaml \
  --env-file deploy/.env --runtime-path deploy/app.env \
  --build-service web --dockerfile deploy/Dockerfile --migrate-service migrate
```

Cet exemple correspond à un projet dont le service `web` référence une image construite jusqu’ici par un script externe. `--build-service` ajoute un fichier de surcharge de construction séparé. Son contexte est la racine du dépôt. Les services qui référencent la même image utilisent la même construction. Pour une image fournie par un registre, il suffit de conserver la référence existante.

Répéter `--compose` pour un second fichier, par exemple une surcharge réseau Linux. Les chemins dans ces fichiers suivent les règles de Compose, relativement au premier fichier. Les chemins de `deploykit.toml` sont relatifs à la racine Git.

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
```

Cet exemple suppose que `web`, `worker`, `db` et `backup` figurent dans le Compose du projet. Les sections `prepare`, `backup` et `migrate` sont facultatives. Les tableaux de tâches nomment d’abord le service à exécuter, puis les arguments éventuels qui remplacent sa commande. La tâche de sauvegarde décide quelles données exporter et écrit dans un emplacement persistant.

`services` sélectionne les services à démarrer. Par défaut, Deploykit choisit les services hors profils et écarte les tâches dédiées de sauvegarde et de migration. Les dépendances Compose de ces services sont incluses. `prepare` permet de démarrer par exemple une base nécessaire à une première migration. Les tâches ponctuelles s’exécutent avec `run --rm --no-deps`.

`env_files` fournit les fichiers d’interpolation de Compose. `runtime_paths` relie à chaque version des fichiers ou dossiers non versionnés du clone, par exemple un secret monté dans un conteneur ou un répertoire de sauvegarde. Créer ces chemins sur le serveur avant le déploiement. Le `.env` de la racine est aussi disponible lorsqu’il existe. Garder les fichiers privés dans le `.gitignore` et hors du contexte de build via le `.dockerignore`. Pour les données persistantes, privilégier un volume nommé ou un dossier hôte explicitement partagé entre versions.

## Exploiter un environnement

Lancer `deploykit` dans un terminal ouvre le menu. Les commandes directes s’exécutent aussi sans interaction.

| Commande | Effet |
| --- | --- |
| `deploykit check` | Valide la configuration du dossier de travail et les noms des services. |
| `deploykit deploy [révision]` | Construit ou récupère les images d’une révision Git locale puis démarre la version. La valeur par défaut est `HEAD`. |
| `deploykit status` | Affiche le projet Compose, la dernière version saine, la précédente, la tentative en cours ou interrompue et les conteneurs présents. |
| `deploykit logs [-f] [service]` | Affiche les derniers journaux. `-f` suit les nouvelles entrées. |
| `deploykit rollback` | Rétablit la version applicative précédente, ou la dernière version saine après une tentative inaboutie. |

Utiliser `--env preprod` ou `DEPLOYKIT_ENV=preprod` pour choisir l’environnement. Le défaut est `local`. Un clone par environnement permet d’attribuer à chacun ses secrets, ses ports et sa base. Le nom du projet Compose dépend du chemin du clone et du nom d’environnement. Une pile déjà en production sous un autre nom demande une bascule explicite, notamment pour les volumes, le proxy et les ports. Pour une branche distante, récupérer la révision avec Git avant de la déployer.

### Simuler une opération

L’option `--dry-run` s’utilise avant ou après la sous-commande. Dans un terminal, `deploykit --dry-run` ouvre le menu en mode simulation pour le déploiement, le retour arrière et l’initialisation proposée quand la configuration est absente.

```sh
deploykit deploy --dry-run
deploykit deploy --dry-run ma-branche
deploykit --env preprod rollback --dry-run
deploykit init --dry-run
```

`deploy --dry-run [révision]` prépare une copie temporaire du commit Git choisi, `HEAD` par défaut, et utilise les chemins locaux déclarés pour valider le modèle Compose et afficher les étapes prévues. `rollback --dry-run` consulte l’état de l’environnement en lecture seule pour sélectionner la version précédente ou la dernière version saine après une tentative inaboutie, puis vérifie les fichiers enregistrés de cette version. Le plugin Compose charge le modèle cible pour ces deux opérations. La préparation des images, leur vérification auprès du moteur Docker, le lancement des tâches et les contrôles de santé des conteneurs ont lieu lors de l’exécution réelle.

Le déploiement simulé lit les blobs versionnés sans exécuter les filtres de checkout de Git. Les fichiers de configuration doivent être exploitables tels que versionnés. Les autres fichiers gérés par Git LFS peuvent rester sous forme de pointeurs pendant la simulation.

`init --dry-run` vérifie les collisions et affiche les noms des fichiers proposés. Le plugin Compose est utilisé pour examiner un Compose existant. En terminal, l’assistant pose les questions de configuration sauf avec `--yes`, puis termine après l’aperçu. Sans terminal, il applique les choix fournis et les valeurs par défaut de `--yes`. Si plusieurs fichiers Compose sont détectés, préciser `--compose`. Sans Compose ni Dockerfile, fournir `--image`.

Avec `--dry-run`, `check`, `status` et `logs` effectuent leur consultation habituelle, y compris le suivi avec `logs -f`.

## Versions, échecs et données

Chaque déploiement conserve une copie des fichiers suivis au commit demandé. Les images concernées, y compris celles partagées entre plusieurs services, reçoivent des tags locaux propres à la tentative. Le kit mémorise aussi leurs identifiants Docker. Les étapes s’enchaînent dans cet ordre.

1. Valider le modèle Compose de la révision et préparer ses images.
2. Démarrer les dépendances indiquées dans `prepare` et attendre leur démarrage.
3. Exécuter la sauvegarde puis la migration si elles sont configurées.
4. Démarrer les services et attendre `docker compose up --wait`.
5. Enregistrer la version comme active après la réussite de cette attente.

Ajouter un `HEALTHCHECK` à l’image ou un `healthcheck` au service pour vérifier que l’application répond effectivement. Pour un service dépourvu de sonde, Compose vérifie qu’il tourne. Lors d’une bascule partielle, `status` conserve la dernière version saine et indique l’étape tentée. Après un échec, `rollback` réapplique les images et le Compose de cette version. Les migrations restent appliquées et les secrets locaux gardent leurs valeurs courantes. Une restauration de données relève de la procédure du projet.

Les versions et le verrou de déploiement résident dans `$XDG_STATE_HOME/deploykit`, par défaut `~/.local/state/deploykit`. Utiliser le même compte et le même moteur Docker pour chaque opération sur un environnement. Les images et les répertoires des versions sont conservés sur l’hôte. Tenir compte de leur occupation disque et préserver au minimum les versions active et précédente. Deploykit cible un hôte et une plateforme d’image par environnement. Les sources construites doivent être disponibles dans l’arbre Git du projet, y compris les dépendances de build nécessaires. Les sous-modules Git demandent une préparation spécifique en amont.

## Vérifier et distribuer

```sh
make test
make smoke
make dist
```

`make smoke` utilise un moteur Docker local pour tester deux commits, le service HTTP, les journaux, le rollback et la reprise après un échec de migration ou de santé. Le test utilise son propre clone et son propre projet Compose. Pour tester une mise à niveau, passer l’ancien binaire en second argument à `./tests/smoke.sh ./bin/deploykit`.

Sur macOS, `make dist` produit les quatre archives Linux et macOS avec leurs sommes SHA-256 dans `dist/`. Sur Linux, il produit les deux archives Linux. Installer les bibliothèques standard des cibles voulues avec `rustup target add`. Les cibles Linux sont `x86_64-unknown-linux-musl` et `aarch64-unknown-linux-musl`. Les cibles macOS sont `x86_64-apple-darwin` et `aarch64-apple-darwin` et utilisent le SDK des outils de développement Apple. Pour construire une seule archive, par exemple, lancer `./scripts/package.sh aarch64-unknown-linux-musl`.

Deploykit est distribué sous licence MIT. Les notices des dépendances se trouvent dans `NOTICE`.
