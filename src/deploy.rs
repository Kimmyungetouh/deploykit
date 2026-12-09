use crate::{
    compose::{Compose, Model, read_pins, verify_pins},
    config::{self, Settings, service_name},
    lang::{msg, say, tr, warning},
    process::{command, git, text, with_input},
    state::{Attempt, Project, Release, State, private_dir, read_json, utc, write_json},
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, Permissions},
    io,
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

fn preview_switch(services: &[String], cfg: &Settings) {
    say!(
        "Start the services: {}",
        "Démarrer les services : {}",
        services.join(", ")
    );
    say!(
        "Wait for the health checks (time limit: {} s).",
        "Attendre les contrôles de santé (délai maximal : {} s).",
        cfg.wait_seconds
    );
    say!(
        "Remove the orphan containers of the project.",
        "Supprimer les conteneurs orphelins du projet."
    );
}

impl Project {
    pub fn check(&self) -> Result<()> {
        let head = command(&self.root, "git")
            .args(["rev-parse", "--verify", "HEAD"])
            .output()?;
        let sha = if head.status.success() {
            String::from_utf8(head.stdout)?
        } else {
            String::new()
        };
        let cfg = Settings::load(&self.root)?;
        let plan = Compose::new(&self.root, self, &cfg, sha.trim())
            .model(false, false)?
            .plan(&cfg)?;
        for p in &cfg.runtime_paths {
            ensure!(
                self.root.join(p).try_exists()?,
                msg!("required local path: {p}", "chemin local requis : {p}")
            );
        }
        say!(
            "Configuration valid for {}.\nServices to start: {}",
            "Configuration valide pour {}.\nServices à démarrer : {}",
            self.name,
            plan.start.join(", ")
        );
        Ok(())
    }
    fn phase(&self, s: &mut State, r: &Release, phase: &str) -> Result<()> {
        println!("• {phase}");
        s.attempt = Some(Attempt {
            target: r.clone(),
            phase: phase.into(),
        });
        self.save(s)
    }
    /// The name to resolve for a requested revision. A branch name designates
    /// the branch of `origin`, fetched first: the local branches of a server
    /// are often behind. `HEAD` stays the commit of the clone.
    fn remote_revision(&self, revision: &str, dry_run: bool) -> Result<String> {
        let quiet = |cmd: &mut std::process::Command| {
            cmd.stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        if revision == "HEAD"
            || !quiet(git(&self.root, dry_run).args(["remote", "get-url", "origin"]))
        {
            return Ok(revision.to_owned());
        }
        // A simulation writes nothing, so it reads the references already fetched.
        if !dry_run
            && !command(&self.root, "git")
                .args(["fetch", "--quiet", "origin"])
                .status()?
                .success()
        {
            warning!(
                "git fetch failed: using the local references.",
                "git fetch a échoué : utilisation des références locales."
            );
        }
        let branch = format!("refs/remotes/origin/{revision}");
        Ok(
            if quiet(git(&self.root, dry_run).args(["show-ref", "--verify", "--quiet", &branch])) {
                format!("origin/{revision}")
            } else {
                revision.to_owned()
            },
        )
    }
    /// Runs a Compose command on the last healthy release, with its files and
    /// its images, or on the clone before the first deployment.
    pub fn compose(&self, args: &[String], dry_run: bool) -> Result<()> {
        if dry_run {
            say!(
                "Simulated: docker compose {} in the project {}",
                "Simulation : docker compose {} dans le projet {}",
                args.join(" "),
                self.name
            );
            return Ok(());
        }
        let Some(release) = self.load()?.active else {
            let cfg = Settings::load(&self.root)?;
            return Compose::new(&self.root, self, &cfg, "").passthrough(args);
        };
        let base = self.dir.join("releases").join(&release.id);
        let src = base.join("src");
        let cfg = Settings::load(&src)?;
        let mut compose = Compose::new(&src, self, &cfg, &release.commit);
        compose.overlay = Some(base.join("images.compose.json"));
        compose.passthrough(args)
    }
    pub fn deploy(&self, revision: &str, dry_run: bool) -> Result<()> {
        let _lock = (!dry_run).then(|| self.lock()).transpose()?;
        let mut state = self.load()?;
        let target = self.remote_revision(revision, dry_run)?;
        let sha = text(git(&self.root, dry_run).args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{target}^{{commit}}"),
        ]))
        .with_context(|| {
            msg!(
                "local revision not found: {revision}",
                "révision locale introuvable : {revision}"
            )
        })?;
        ensure!(
            sha.len() >= 12 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            tr("invalid Git revision", "révision Git invalide")
        );
        // An untracked configuration is deployed as it is, so it is not reported here.
        if !dry_run
            && text(command(&self.root, "git").args([
                "status",
                "--porcelain",
                "--untracked-files=normal",
            ]))?
            .lines()
            .any(|line| line != format!("?? {}", config::NAME))
        {
            warning!(
                "The repository has local changes. Deploying from the Git revision and the declared runtime paths.",
                "Le dépôt contient des changements locaux. Déploiement depuis la révision Git et les chemins d’exécution déclarés."
            );
        }
        let directory = if dry_run {
            let state_home = self.dir.parent().and_then(|dir| dir.canonicalize().ok());
            let parent = [
                std::env::temp_dir(),
                PathBuf::from("/tmp"),
                PathBuf::from("/var/tmp"),
            ]
            .into_iter()
            .filter_map(|dir| dir.canonicalize().ok())
            .find(|dir| {
                !dir.starts_with(&self.root)
                    && !state_home
                        .as_ref()
                        .is_some_and(|state| dir.starts_with(state))
            })
            .context(tr(
                "no temporary directory outside the clone and the state directory",
                "aucun dossier temporaire hors du clone et du répertoire d’état",
            ))?;
            tempfile::Builder::new()
                .prefix("deploykit-")
                .permissions(Permissions::from_mode(0o700))
                .tempdir_in(parent)?
        } else {
            let releases = self.dir.join("releases");
            private_dir(&releases)?;
            tempfile::Builder::new()
                .prefix(&format!("{}-", &sha[..12]))
                .disable_cleanup(true)
                .tempdir_in(releases)?
        };
        let base = directory.path();
        let release = Release {
            id: base.file_name().unwrap().to_string_lossy().into_owned(),
            commit: sha,
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|elapsed| elapsed.as_secs()),
        };
        if !dry_run {
            say!(
                "Deploying {} to {}",
                "Déploiement de {} dans {}",
                release.commit,
                self.name
            );
            self.phase(
                &mut state,
                &release,
                tr("preparing the revision", "préparation de la révision"),
            )?;
        }
        let src = self.snapshot(&release.commit, base, dry_run)?;
        // A configuration that the commit does not contain comes from the clone.
        // The release keeps its own copy, which a rollback reads again.
        let local = self.root.join(config::NAME);
        if fs::symlink_metadata(src.join(config::NAME)).is_err() && local.is_file() {
            fs::copy(&local, src.join(config::NAME))?;
            say!(
                "This commit does not contain {}: using the file of the clone.",
                "Ce commit ne contient pas {} : utilisation du fichier du clone.",
                config::NAME
            );
        }
        let cfg = Settings::load(&src)?;
        self.runtime(&src, &cfg)?;
        let mut cc = Compose::new(&src, self, &cfg, &release.commit);
        let plan = cc.model(false, dry_run)?.plan(&cfg)?;
        if dry_run {
            say!(
                "Simulated deployment of {} ({revision})",
                "Simulation du déploiement de {} ({revision})",
                release.commit
            );
            say!(
                "Environment: {} · Compose project: {}",
                "Environnement : {} · Projet Compose : {}",
                self.env,
                self.name
            );
            plan.preview_images();
            say!(
                "Keep a local reference per image for the rollback.",
                "Conserver une référence locale par image pour le retour arrière."
            );
            if !plan.dependencies.is_empty() {
                say!(
                    "Compose dependencies: {}",
                    "Dépendances Compose : {}",
                    plan.dependencies.into_iter().collect::<Vec<_>>().join(", ")
                );
            }
            if !cfg.prepare.is_empty() {
                say!(
                    "Start the dependencies before the tasks: {}",
                    "Démarrer les dépendances avant les tâches : {}",
                    cfg.prepare.join(", ")
                );
            }
            let limit = cfg
                .task_timeout_seconds
                .map(|limit| msg!(" (time limit: {limit} s)", " (délai maximal : {limit} s)"))
                .unwrap_or_default();
            for (label, task) in [
                (tr("Backup", "Sauvegarde"), &cfg.backup),
                ("Migration", &cfg.migrate),
            ] {
                if let Some(service) = task.first() {
                    say!("{label}: {service}{limit}", "{label} : {service}{limit}");
                }
            }
            preview_switch(&plan.start, &cfg);
            return Ok(());
        }
        self.phase(
            &mut state,
            &release,
            tr(
                "building and keeping the images",
                "construction et conservation des images",
            ),
        )?;
        cc.freeze(&plan, &release.id, base)?;
        write_json(&base.join("services.json"), &plan.start)?;
        if !cfg.prepare.is_empty() {
            self.phase(
                &mut state,
                &release,
                tr(
                    "starting the declared dependencies",
                    "démarrage des dépendances déclarées",
                ),
            )?;
            cc.up(&cfg.prepare, false)?;
        }
        for (label, slug, task) in [
            (tr("backup", "sauvegarde"), "backup", &cfg.backup),
            ("migration", "migrate", &cfg.migrate),
        ] {
            if !task.is_empty() {
                self.phase(&mut state, &release, label)?;
                cc.hook(slug, task).context(label)?;
            }
        }
        self.phase(
            &mut state,
            &release,
            tr("start and health checks", "démarrage et contrôles de santé"),
        )?;
        cc.up(&plan.start, true).context(tr(
            "incomplete switch, see status or run rollback",
            "bascule incomplète, consulter status ou lancer rollback",
        ))?;
        state.previous = state.active.replace(release.clone());
        state.history.insert(0, release.clone());
        state.attempt = None;
        state.stopped = false;
        self.save(&state)?;
        say!("Active release: {}", "Version active : {}", release.commit);
        Ok(())
    }
    pub fn rollback(&self, version: Option<&str>, dry_run: bool) -> Result<()> {
        let _lock = (!dry_run).then(|| self.lock()).transpose()?;
        let mut s = self.load()?;
        let recovering = s.attempt.is_some() || s.stopped;
        let r = match version {
            Some(wanted) => s.find(wanted)?.clone(),
            None => if recovering { &s.active } else { &s.previous }
                .clone()
                .context(tr(
                    "no healthy release available for this rollback",
                    "aucune version saine disponible pour ce retour arrière",
                ))?,
        };
        ensure!(
            matches!(
                Path::new(&r.id).components().collect::<Vec<_>>().as_slice(),
                [Component::Normal(_)]
            ),
            tr(
                "invalid release identifier",
                "identifiant de version invalide"
            )
        );
        let base = self.dir.join("releases").join(&r.id);
        let src = base.join("src");
        let cfg = Settings::load(&src)?;
        let mut cc = Compose::new(&src, self, &cfg, &r.commit);
        let overlay = base.join("images.compose.json");
        cc.overlay = Some(overlay.clone());
        let pins = read_pins(&base)?;
        let services: Vec<String> = read_json(&base.join("services.json"))?;
        ensure!(
            !services.is_empty() && services.iter().all(|s| service_name(s)),
            tr(
                "invalid list of recorded services",
                "liste des services enregistrés invalide"
            )
        );
        if dry_run {
            let frozen: Model = read_json(&overlay)?;
            ensure!(
                services
                    .iter()
                    .all(|name| frozen.services.contains_key(name))
                    && frozen
                        .services
                        .values()
                        .all(|svc| svc.pull_policy == "never" && pins.contains_key(&svc.image)),
                tr(
                    "the image override does not match the recorded services and images",
                    "surcharge des images incompatible avec les services et les images enregistrés"
                )
            );
            let model = cc.model(false, true)?;
            ensure!(
                services
                    .iter()
                    .all(|name| model.services.contains_key(name)),
                tr(
                    "recorded service missing from the Compose file",
                    "service enregistré absent du Compose"
                )
            );
            let target = if version.is_some() {
                tr("requested release", "version demandée")
            } else if s.stopped {
                tr(
                    "last healthy release after a stop",
                    "dernière version saine après un arrêt",
                )
            } else if recovering {
                tr(
                    "last healthy release after an interrupted attempt",
                    "dernière version saine après une tentative interrompue",
                )
            } else {
                tr("previous release", "version précédente")
            };
            say!(
                "Simulated rollback to {} ({target})",
                "Simulation du retour arrière vers {} ({target})",
                r.commit
            );
            say!(
                "Environment: {} · Compose project: {}",
                "Environnement : {} · Projet Compose : {}",
                self.env,
                self.name
            );
            say!(
                "During the rollback, check the digests of the recorded images ({}) with the Docker engine.",
                "Lors du retour arrière, vérifier les empreintes des images enregistrées ({}) auprès du moteur Docker.",
                pins.len()
            );
            preview_switch(&services, &cfg);
            say!(
                "The applied migrations are kept.",
                "Les migrations appliquées sont conservées."
            );
            return Ok(());
        }
        verify_pins(&base, &pins)?;
        self.phase(
            &mut s,
            &r,
            tr(
                "rollback and health checks",
                "retour arrière et contrôles de santé",
            ),
        )?;
        cc.up(&services, true)?;
        if !s.is_active(&r) {
            s.previous = s.active.replace(r.clone());
        }
        s.attempt = None;
        s.stopped = false;
        self.save(&s)?;
        say!(
            "Active release: {}. The applied migrations are kept.",
            "Version active : {}. Les migrations appliquées sont conservées.",
            r.commit
        );
        Ok(())
    }
    // Query the current project by label even if its last revision cannot start.
    fn observe(&self, services: &[&str], args: &[&str]) -> Result<()> {
        let model: BTreeMap<_, _> = services
            .iter()
            .map(|&s| (s, json!({"image":"scratch"})))
            .collect();
        let mut cmd = command(&self.root, "docker");
        cmd.args(["compose", "-p", &self.name, "-f", "-"])
            .args(args);
        with_input(&mut cmd, &serde_json::to_vec(&json!({"services":model}))?)
    }
    fn print_attempt(s: &State) {
        if let Some(a) = &s.attempt {
            say!(
                "Unvalidated attempt: {} ({})",
                "Tentative non validée : {} ({})",
                a.target.commit,
                a.phase
            );
        }
    }
    pub fn status(&self) -> Result<()> {
        let s = self.load()?;
        say!("Compose project: {}", "Projet Compose : {}", self.name);
        match &s.active {
            Some(r) => say!(
                "Last healthy release: {}",
                "Dernière version saine : {}",
                r.commit
            ),
            None => say!(
                "No healthy release recorded.",
                "Aucune version saine enregistrée."
            ),
        }
        if let Some(r) = &s.previous {
            say!("Previous release: {}", "Version précédente : {}", r.commit);
        }
        Self::print_attempt(&s);
        if s.stopped {
            say!(
                "Environment stopped by depkit down.",
                "Environnement arrêté par depkit down."
            );
        }
        if s.active.is_some() || s.attempt.is_some() {
            self.observe(&[], &["ps", "--all", "--orphans=true"])?;
        }
        Ok(())
    }
    pub fn releases(&self) -> Result<()> {
        let s = self.load()?;
        if s.history.is_empty() {
            say!(
                "No release recorded for {}.",
                "Aucune version enregistrée pour {}.",
                self.name
            );
        } else {
            say!(
                "Releases of {}, most recent first:",
                "Versions de {}, de la plus récente à la plus ancienne :",
                self.name
            );
        }
        for r in &s.history {
            let role = if s.is_active(r) {
                "  active"
            } else if s.is_previous(r) {
                tr("  previous", "  précédente")
            } else {
                ""
            };
            let date =
                r.at.map_or_else(|| tr("unknown date", "date inconnue").into(), utc);
            println!("{}  {}  {date}{role}", r.id, r.commit);
        }
        Self::print_attempt(&s);
        Ok(())
    }
    /// Deletes the directories and the image references of releases that are
    /// neither among the `keep` most recent ones nor referenced by the state.
    pub fn prune(&self, keep: usize, dry_run: bool) -> Result<()> {
        ensure!(
            keep >= 1,
            tr("--keep expects at least 1", "--keep attend au moins 1")
        );
        let _lock = (!dry_run).then(|| self.lock()).transpose()?;
        let mut s = self.load()?;
        let kept: BTreeSet<String> = s
            .history
            .iter()
            .take(keep)
            .chain(&s.active)
            .chain(&s.previous)
            .chain(s.attempt.as_ref().map(|a| &a.target))
            .map(|r| r.id.clone())
            .collect();
        let releases = self.dir.join("releases");
        let mut stale = BTreeSet::new();
        match fs::read_dir(&releases) {
            Ok(entries) => {
                for entry in entries {
                    let name = entry?.file_name().to_string_lossy().into_owned();
                    if !kept.contains(&name) {
                        stale.insert(name);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => {
                return Err(e).context(tr(
                    "reading the recorded releases",
                    "lecture des versions enregistrées",
                ));
            }
        }
        if dry_run {
            say!(
                "Simulated pruning of {}",
                "Simulation du nettoyage de {}",
                self.name
            );
            for id in &stale {
                say!(
                    "Delete release {id} and its images.",
                    "Supprimer la version {id} et ses images."
                );
            }
            say!(
                "Releases to delete: {} · Releases kept: {}",
                "Versions à supprimer : {} · Versions conservées : {}",
                stale.len(),
                kept.len()
            );
            return Ok(());
        }
        for (reference, release) in Compose::release_tags(self)? {
            if kept.contains(&release) {
                continue;
            }
            let removed = command(&self.root, "docker")
                .args(["image", "rm", &reference])
                .stdout(std::process::Stdio::null())
                .status()?;
            if !removed.success() {
                warning!(
                    "Image still in use: {reference}. Run prune again after its containers are stopped.",
                    "Image encore utilisée : {reference}. Relancer prune après l’arrêt de ses conteneurs."
                );
            }
        }
        for id in &stale {
            let path = releases.join(id);
            if fs::symlink_metadata(&path)?.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            }
            .with_context(|| msg!("deleting {}", "suppression de {}", path.display()))?;
            say!("Release deleted: {id}", "Version supprimée : {id}");
        }
        s.history.retain(|r| kept.contains(&r.id));
        self.save(&s)?;
        say!(
            "Releases deleted: {} · Releases kept: {}",
            "Versions supprimées : {} · Versions conservées : {}",
            stale.len(),
            kept.len()
        );
        Ok(())
    }
    fn deployed_services(&self) -> Result<String> {
        text(command(&self.root, "docker").args([
            "ps",
            "-a",
            "--filter",
            &format!("label=com.docker.compose.project={}", self.name),
            "--format",
            r#"{{.Label "com.docker.compose.service"}}"#,
        ]))
    }
    /// Stops the environment. Volumes, images and recorded releases remain.
    pub fn down(&self, dry_run: bool) -> Result<()> {
        let recorded = self.load()?;
        ensure!(
            recorded.active.is_some() || recorded.attempt.is_some(),
            tr("no deployment recorded", "aucun déploiement enregistré")
        );
        if dry_run {
            say!(
                "Simulated stop of {}",
                "Simulation de l’arrêt de {}",
                self.name
            );
            say!(
                "Stop and remove the containers and the networks of the Compose project.",
                "Arrêter et supprimer les conteneurs et les réseaux du projet Compose."
            );
            say!(
                "Keep the volumes, the images and the recorded releases.",
                "Conserver les volumes, les images et les versions enregistrées."
            );
            return Ok(());
        }
        let _lock = self.lock()?;
        let mut s = self.load()?;
        let labels = self.deployed_services()?;
        let names: Vec<_> = labels.split_whitespace().collect();
        self.observe(&names, &["down", "--remove-orphans"])?;
        // Networks declared by the project are absent from the stand-in model.
        let networks = text(command(&self.root, "docker").args([
            "network",
            "ls",
            "-q",
            "--filter",
            &format!("label=com.docker.compose.project={}", self.name),
        ]))?;
        for id in networks.split_whitespace() {
            let removed = command(&self.root, "docker")
                .args(["network", "rm", id])
                .stdout(std::process::Stdio::null())
                .status()?;
            if !removed.success() {
                warning!(
                    "Network kept by the Docker engine: {id}",
                    "Réseau conservé par le moteur Docker : {id}"
                );
            }
        }
        s.attempt = None;
        s.stopped = true;
        self.save(&s)?;
        say!(
            "Environment {} stopped. The volumes, the images and the releases are kept.",
            "Environnement {} arrêté. Les volumes, les images et les versions sont conservés.",
            self.name
        );
        if let Some(r) = &s.active {
            say!(
                "Restart release {} with depkit rollback, or deploy a revision.",
                "Relancer la version {} avec depkit rollback, ou déployer une révision.",
                r.commit
            );
        }
        Ok(())
    }
    pub fn logs(&self, follow: bool, service: Option<&str>) -> Result<()> {
        let s = self.load()?;
        ensure!(
            s.active.is_some() || s.attempt.is_some(),
            tr("no deployment recorded", "aucun déploiement enregistré")
        );
        let labels = self.deployed_services()?;
        let names: Vec<_> = labels.split_whitespace().collect();
        let mut args = vec!["logs", "--tail", "100"];
        if follow {
            args.push("-f");
        }
        if let Some(n) = service {
            ensure!(
                service_name(n) && names.contains(&n),
                msg!(
                    "no container for service {n}",
                    "aucun conteneur pour le service {n}"
                )
            );
            args.push(n);
        }
        self.observe(&names, &args)
    }
}
