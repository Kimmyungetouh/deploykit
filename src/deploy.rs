use crate::{
    compose::{Compose, verify_pins},
    config::{Settings, service_name},
    process::{command, text, with_input},
    state::{Attempt, Project, Release, State, private_dir, read_json, write_json},
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::{Component, Path},
};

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
            .model(false)?
            .plan(&cfg)?;
        for p in &cfg.runtime_paths {
            ensure!(self.root.join(p).try_exists()?, "chemin local requis : {p}");
        }
        println!(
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
    pub fn deploy(&self, revision: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut state = self.load()?;
        let sha = text(command(&self.root, "git").args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ]))
        .with_context(|| format!("révision locale introuvable : {revision}"))?;
        ensure!(
            sha.len() >= 12 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "révision Git invalide"
        );
        if !text(command(&self.root, "git").args([
            "status",
            "--porcelain",
            "--untracked-files=normal",
        ]))?
        .is_empty()
        {
            eprintln!(
                "Le dépôt contient des changements locaux. Déploiement depuis la révision Git et les chemins d’exécution déclarés."
            );
        }
        let releases = self.dir.join("releases");
        private_dir(&releases)?;
        let base = tempfile::Builder::new()
            .prefix(&format!("{}-", &sha[..12]))
            .tempdir_in(&releases)?
            .keep();
        let release = Release {
            id: base.file_name().unwrap().to_string_lossy().into_owned(),
            commit: sha,
        };
        println!("Déploiement de {} dans {}", release.commit, self.name);
        self.phase(&mut state, &release, "préparation de la révision")?;
        let src = self.snapshot(&release.commit, &base)?;
        let cfg = Settings::load(&src)?;
        self.runtime(&src, &cfg)?;
        let mut cc = Compose::new(&src, self, &cfg, &release.commit);
        let model = cc.model(false)?;
        let plan = model.plan(&cfg)?;
        self.phase(
            &mut state,
            &release,
            "construction et conservation des images",
        )?;
        cc.freeze(&model, &plan, &release.id, &base)?;
        write_json(&base.join("services.json"), &plan.start)?;
        if !cfg.prepare.is_empty() {
            self.phase(&mut state, &release, "démarrage des dépendances déclarées")?;
            cc.up(&cfg.prepare, false)?;
        }
        for (label, task) in [("sauvegarde", &cfg.backup), ("migration", &cfg.migrate)] {
            if !task.is_empty() {
                self.phase(&mut state, &release, label)?;
                cc.hook(task).context(label)?;
            }
        }
        self.phase(&mut state, &release, "démarrage et contrôles de santé")?;
        cc.up(&plan.start, true)
            .context("bascule incomplète, consulter status ou lancer rollback")?;
        state.previous = state.active.replace(release.clone());
        state.attempt = None;
        self.save(&state)?;
        println!("Version active : {}", release.commit);
        Ok(())
    }
    pub fn rollback(&self) -> Result<()> {
        let _lock = self.lock()?;
        let mut s = self.load()?;
        let recovering = s.attempt.is_some();
        let r = if recovering { &s.active } else { &s.previous }
            .clone()
            .context("aucune version saine disponible pour ce retour arrière")?;
        ensure!(
            matches!(
                Path::new(&r.id).components().collect::<Vec<_>>().as_slice(),
                [Component::Normal(_)]
            ),
            "identifiant de version invalide"
        );
        let base = self.dir.join("releases").join(&r.id);
        let src = base.join("src");
        let cfg = Settings::load(&src)?;
        let mut cc = Compose::new(&src, self, &cfg, &r.commit);
        cc.overlay = Some(base.join("images.compose.json"));
        verify_pins(&base)?;
        let services: Vec<String> = read_json(&base.join("services.json"))?;
        ensure!(
            !services.is_empty() && services.iter().all(|s| service_name(s)),
            "liste des services enregistrés invalide"
        );
        self.phase(&mut s, &r, "retour arrière et contrôles de santé")?;
        cc.up(&services, true)?;
        if !recovering {
            std::mem::swap(&mut s.active, &mut s.previous);
        }
        s.attempt = None;
        self.save(&s)?;
        println!(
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
    pub fn status(&self) -> Result<()> {
        let s = self.load()?;
        println!("Projet Compose : {}", self.name);
        match &s.active {
            Some(r) => println!("Dernière version saine : {}", r.commit),
            None => println!("Aucune version saine enregistrée."),
        }
        if let Some(r) = s.previous {
            println!("Version précédente : {}", r.commit);
        }
        if let Some(a) = &s.attempt {
            println!("Tentative non validée : {} ({})", a.target.commit, a.phase);
        }
        if s.active.is_some() || s.attempt.is_some() {
            self.observe(&[], &["ps", "--all", "--orphans=true"])?;
        }
        Ok(())
    }
    pub fn logs(&self, follow: bool, service: Option<&str>) -> Result<()> {
        let s = self.load()?;
        ensure!(
            s.active.is_some() || s.attempt.is_some(),
            "aucun déploiement enregistré"
        );
        let labels = text(command(&self.root, "docker").args([
            "ps",
            "-a",
            "--filter",
            &format!("label=com.docker.compose.project={}", self.name),
            "--format",
            r#"{{.Label "com.docker.compose.service"}}"#,
        ]))?;
        let names: Vec<_> = labels.split_whitespace().collect();
        let mut args = vec!["logs", "--tail", "100"];
        if follow {
            args.push("-f");
        }
        if let Some(n) = service {
            ensure!(
                service_name(n) && names.contains(&n),
                "aucun conteneur pour le service {n}"
            );
            args.push(n);
        }
        self.observe(&names, &args)
    }
}
