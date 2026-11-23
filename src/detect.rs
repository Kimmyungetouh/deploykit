use std::{fs, path::Path};
use toml::Value;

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
    [
        ("mix.exs", "Elixir"),
        ("go.mod", "Go"),
        ("package.json", "JavaScript / TypeScript"),
    ]
    .into_iter()
    .find(|(file, _)| dir.join(file).is_file())
    .map_or("générique", |(_, name)| name)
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
pub fn port(path: &Path) -> u16 {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .find_map(|s| {
            let mut fields = s.split_whitespace();
            if !fields.next()?.eq_ignore_ascii_case("EXPOSE") {
                return None;
            }
            let n = fields.next()?;
            n.strip_suffix("/tcp")
                .unwrap_or(n)
                .parse::<u16>()
                .ok()
                .filter(|n| *n > 0)
        })
        .unwrap_or(8080)
}
