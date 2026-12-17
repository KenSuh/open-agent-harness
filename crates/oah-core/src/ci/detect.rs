use super::strip;
use crate::config::{SourceConfig, Value};
use regex::Regex;
use std::{fs, path::Path, sync::LazyLock};

pub struct Step {
    pub name: &'static str,
    pub run: String,
}

impl Step {
    fn new(name: &'static str, run: impl Into<String>) -> Self {
        Self {
            name,
            run: run.into(),
        }
    }
}

#[derive(Clone, Copy)]
enum Ecosystem {
    Python,
    Node,
    Go,
    Rust,
}

pub struct Detection {
    ecosystem: Ecosystem,
    pub label: &'static str,
    pub reason: String,
    pub steps: Vec<Step>,
}

impl Detection {
    pub(super) fn setup(&self) -> Option<&'static str> {
        Some(match self.ecosystem {
            Ecosystem::Python => include_str!("../../../../src/oah/templates/ci/setup-python.yml"),
            Ecosystem::Node => include_str!("../../../../src/oah/templates/ci/setup-node.yml"),
            Ecosystem::Go => include_str!("../../../../src/oah/templates/ci/setup-go.yml"),
            Ecosystem::Rust => return None,
        })
    }
}

pub fn detect(root: &Path) -> Vec<Detection> {
    detect_with(root, |path| fs::read(path).ok())
}

pub(crate) fn detect_with(
    root: &Path,
    mut read: impl FnMut(&Path) -> Option<Vec<u8>>,
) -> Vec<Detection> {
    let mut read = |path: &Path| {
        if !path.is_file() {
            return None;
        }
        let text = String::from_utf8(read(path)?).ok()?;
        Some(
            text.strip_prefix('\u{feff}')
                .unwrap_or(&text)
                .replace("\r\n", "\n"),
        )
    };
    [
        python(root, &mut read),
        node(root, &mut read),
        root.join("go.mod").is_file().then(|| Detection {
            ecosystem: Ecosystem::Go,
            label: "Go",
            reason: "found go.mod".into(),
            steps: vec![Step::new("Run tests", "go test ./...")],
        }),
        root.join("Cargo.toml").is_file().then(|| Detection {
            ecosystem: Ecosystem::Rust,
            label: "Rust (cargo)",
            reason: "found Cargo.toml".into(),
            steps: vec![Step::new("Run tests", "cargo test")],
        }),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn node(root: &Path, read: &mut impl FnMut(&Path) -> Option<String>) -> Option<Detection> {
    let text = read(&root.join("package.json"))?;
    let data = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    let test = data.get("scripts")?.get("test")?.as_str()?;
    (!strip(test).is_empty()).then(|| Detection {
        ecosystem: Ecosystem::Node,
        label: "Node.js (npm)",
        reason: "found package.json with a test script".into(),
        steps: vec![
            Step::new("Install dependencies", "npm ci"),
            Step::new("Run tests", "npm test"),
        ],
    })
}

fn is_pytest(requirement: &str) -> bool {
    let requirement = requirement.trim_start_matches(crate::intent::python_space);
    let name: String = requirement
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        .collect();
    let name = name.to_ascii_lowercase().replace(['.', '_'], "-");
    name == "pytest" || name.starts_with("pytest-")
}

fn pytest_in_project(config: &SourceConfig) -> bool {
    let data = config.file().values();
    if data
        .get_path(&["tool", "pytest"])
        .and_then(Value::as_table)
        .is_some()
    {
        return true;
    }
    let optional = data
        .get_path(&["project", "optional-dependencies"])
        .and_then(Value::as_table);
    let groups = data.get("dependency-groups").and_then(Value::as_table);
    data.get_path(&["project", "dependencies"])
        .into_iter()
        .chain(
            optional
                .into_iter()
                .chain(groups)
                .flat_map(|table| table.iter().map(|(_, value)| value)),
        )
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .any(is_pytest)
}

fn pytest_reason(
    root: &Path,
    pyproject: Option<&SourceConfig>,
    read: &mut impl FnMut(&Path) -> Option<String>,
) -> Option<String> {
    for name in ["pytest.ini", "conftest.py", "tests/conftest.py"] {
        if root.join(name).is_file() {
            return Some(name.into());
        }
    }
    if pyproject.is_some_and(pytest_in_project) {
        return Some("pyproject.toml".into());
    }
    if read(&root.join("setup.cfg"))
        .is_some_and(|text| text.lines().any(|line| strip(line) == "[tool:pytest]"))
    {
        return Some("setup.cfg".into());
    }
    let mut files: Vec<_> = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| name_matches(path, "requirements", ".txt") && path.is_file())
        .collect();
    files.sort_unstable();
    files.into_iter().find_map(|path| {
        read(&path)?
            .split('\n')
            .any(is_pytest)
            .then(|| path.file_name().unwrap().to_string_lossy().into_owned())
    })
}

fn name_matches(path: &Path, prefix: &str, suffix: &str) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let name = if cfg!(windows) {
        name.to_ascii_lowercase()
    } else {
        name.to_owned()
    };
    name.starts_with(prefix) && name.ends_with(suffix)
}

fn has_python_tests(folder: &Path) -> bool {
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if name_matches(&path, "", ".py") && path.is_file() {
                return true;
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if fs::symlink_metadata(&path)
                        .is_ok_and(|meta| meta.file_attributes() & 0x400 != 0)
                    {
                        continue;
                    }
                }
                folders.push(path);
            }
        }
    }
    false
}

fn discoverable(folder: &Path) -> bool {
    static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[\p{XID_Start}_]\p{XID_Continue}*\z").expect("Python identifier pattern")
    });
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            name_matches(&path, "test", ".py")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| IDENTIFIER.is_match(stem))
                && path.is_file()
        })
}

const UNITTEST_GUARD: &str = concat!(
    "import re, subprocess, sys; ",
    "result = subprocess.run([sys.executable, *sys.argv[1:]], stderr=subprocess.PIPE, text=True); ",
    "sys.stderr.write(result.stderr); ",
    "ran_tests = result.returncode != 5 and re.search(r'^Ran [1-9][0-9]* tests? in ', result.stderr, re.MULTILINE); ",
    "sys.stderr.write('No tests ran; add tests or edit the Run tests step in ",
    ".github/workflows/oah-ci.yml, then push again.\\n' if not ran_tests else ''); ",
    "sys.exit(result.returncode if ran_tests else 1)",
);

fn python(root: &Path, read: &mut impl FnMut(&Path) -> Option<String>) -> Option<Detection> {
    let mut markers: Vec<_> = ["pyproject.toml", "setup.cfg"]
        .into_iter()
        .filter(|name| root.join(name).is_file())
        .collect();
    let tests = root.join("tests");
    if markers.is_empty() && has_python_tests(&tests) {
        markers.push("a tests/ folder with Python files");
    }
    if markers.is_empty() {
        return None;
    }
    let pyproject = markers
        .contains(&"pyproject.toml")
        .then(|| {
            let text = read(&root.join("pyproject.toml"))?;
            SourceConfig::parse(text.into_bytes(), None, None).ok()
        })
        .flatten();
    let mut steps = Vec::new();
    if root.join("requirements.txt").is_file() {
        steps.push(Step::new(
            "Install requirements",
            "python -m pip install -r requirements.txt",
        ));
    }
    if pyproject
        .as_ref()
        .is_some_and(|p| p.sections().any(|section| section == "project"))
    {
        steps.push(Step::new(
            "Install the project",
            "python -m pip install -e .",
        ));
    }
    let found = markers.join(", ");
    let (label, reason) = if let Some(source) = pytest_reason(root, pyproject.as_ref(), read) {
        steps.push(Step::new("Install pytest", "python -m pip install pytest"));
        steps.push(Step::new("Run tests", "python -m pytest"));
        (
            "Python (pytest)",
            format!("found {found}; pytest is configured in {source}"),
        )
    } else {
        let (tests_folder, root_tests) = (discoverable(&tests), discoverable(root));
        if !tests_folder && !root_tests {
            return None;
        }
        let quoted = UNITTEST_GUARD.replace('\'', "'\"'\"'");
        let mut command = format!("python -c '{quoted}' -m unittest discover");
        if tests_folder && !tests.join("__init__.py").is_file() {
            if root_tests {
                steps.push(Step::new("Run tests at the project root", command.clone()));
            }
            command.push_str(" -s tests");
        }
        steps.push(Step::new("Run tests", command));
        (
            "Python (unittest)",
            format!("found {found}; no pytest configuration, so unittest"),
        )
    };
    Some(Detection {
        ecosystem: Ecosystem::Python,
        label,
        reason,
        steps,
    })
}
