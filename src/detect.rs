use std::{fs, path::Path};
use toml::Value;

pub const PHOENIX: &str = "Elixir / Phoenix";
pub const RAILS: &str = "Ruby / Rails";
pub const LARAVEL: &str = "PHP / Laravel";
pub const NEXT: &str = "JavaScript / Next.js";

fn json_manifest(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}
fn json_dep(manifest: Option<&serde_json::Value>, sections: &[&str], name: &str) -> bool {
    manifest.is_some_and(|m| sections.iter().any(|s| m[s].get(name).is_some()))
}

fn manifest(path: &Path) -> Option<Value> {
    fs::read_to_string(path).ok()?.parse().ok()
}
fn nested<'a>(mut v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    for k in keys {
        v = v.get(k)?;
    }
    Some(v)
}
fn django_dep(line: &str) -> bool {
    let line = line.trim().to_ascii_lowercase();
    line.strip_prefix("django").is_some_and(|rest| {
        rest.is_empty()
            || rest.starts_with(|c: char| c.is_ascii_whitespace() || ";[<=>~!@(".contains(c))
    })
}

fn phoenix_dep(mix: &str) -> bool {
    let mix = mix
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    mix.split('{').skip(1).any(|tuple| {
        tuple
            .trim_start()
            .strip_prefix(":phoenix")
            .is_some_and(|rest| rest.trim_start().starts_with(','))
    })
}

fn rails_dep(gemfile: &str) -> bool {
    gemfile.lines().any(|line| {
        let Some(rest) = line.trim_start().strip_prefix("gem") else {
            return false;
        };
        if !rest.starts_with('(') && !rest.starts_with(char::is_whitespace) {
            return false;
        }
        let argument = rest.trim_start();
        let name = argument.strip_prefix('(').unwrap_or(argument).trim_start();
        name.starts_with("\"rails\"") || name.starts_with("'rails'")
    })
}

pub fn framework(dir: &Path) -> &'static str {
    if let Some(v) = manifest(&dir.join("Cargo.toml")) {
        if nested(&v, &["dependencies", "loco-rs"]).is_some()
            || nested(&v, &["workspace", "dependencies", "loco-rs"]).is_some()
        {
            return "Rust / Loco";
        }
        return "Rust";
    }
    let py = manifest(&dir.join("pyproject.toml"));
    let req = fs::read_to_string(dir.join("requirements.txt")).ok();
    if let Some(ref p) = py {
        let pep = nested(p, &["project", "dependencies"]).and_then(Value::as_array);
        let poetry = nested(p, &["tool", "poetry", "dependencies"]).and_then(Value::as_table);
        if pep.is_some_and(|a| a.iter().filter_map(Value::as_str).any(django_dep))
            || poetry.is_some_and(|t| t.keys().any(|s| s.eq_ignore_ascii_case("django")))
        {
            return "Python / Django";
        }
    }
    if req.as_deref().is_some_and(|s| s.lines().any(django_dep)) {
        return "Python / Django";
    }
    if req.is_some() || py.is_some() {
        return "Python";
    }
    if dir.join("mix.exs").is_file() {
        return if fs::read_to_string(dir.join("mix.exs")).is_ok_and(|mix| phoenix_dep(&mix)) {
            PHOENIX
        } else {
            "Elixir"
        };
    }
    if dir.join("Gemfile").is_file() {
        return if fs::read_to_string(dir.join("Gemfile")).is_ok_and(|gemfile| rails_dep(&gemfile)) {
            RAILS
        } else {
            "Ruby"
        };
    }
    // A Laravel application also carries a package.json for its assets.
    if dir.join("composer.json").is_file() {
        let composer = json_manifest(&dir.join("composer.json"));
        return if json_dep(composer.as_ref(), &["require"], "laravel/framework") {
            LARAVEL
        } else {
            "PHP"
        };
    }
    if dir.join("go.mod").is_file() {
        return "Go";
    }
    if dir.join("package.json").is_file() {
        let package = json_manifest(&dir.join("package.json"));
        return if json_dep(
            package.as_ref(),
            &["dependencies", "devDependencies"],
            "next",
        ) {
            NEXT
        } else {
            "JavaScript / TypeScript"
        };
    }
    crate::lang::tr("generic", "générique")
}

pub fn compose_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    for prefix in ["", "deploy/"] {
        for name in [
            "compose.yaml",
            "compose.yml",
            "docker-compose.yaml",
            "docker-compose.yml",
        ] {
            let path = format!("{prefix}{name}");
            if root.join(&path).is_file() {
                files.push(path);
            }
        }
    }
    files
}
pub fn dockerfile(root: &Path) -> Option<String> {
    ["Dockerfile", "deploy/Dockerfile"]
        .into_iter()
        .find(|f| root.join(f).is_file())
        .map(str::to_owned)
}
pub fn exposed_port(path: &Path) -> Option<u16> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .find_map(|s| {
            let mut fields = s.split_whitespace();
            if !fields.next()?.eq_ignore_ascii_case("EXPOSE") {
                return None;
            }
            fields.find_map(|port| {
                port.strip_suffix("/tcp")
                    .unwrap_or(port)
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port > 0)
            })
        })
}
