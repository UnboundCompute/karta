//! Role files.

use std::path::Path;

use super::SEND;
use crate::common::*;

fn role(dir: &Path, line: &str) -> Result<karta::program::Program, String> {
    let text = agent(&format!("{SEND}  on Message(m) {{}}"));
    try_compile(&text.replace("role \"Be kind.\"", line), dir)
}

#[test]
fn a_role_file_is_filled_in_and_read_when_compiled() {
    let dir = folder("role");
    std::fs::create_dir(dir.join("prompts")).unwrap();
    let file = dir.join("prompts/a.txt");
    std::fs::write(&file, "Help {name}. {{not a name} }").unwrap();
    let line = "role file(\"prompts/a.txt\", name: person)";
    let text = agent(&format!(
        "{SEND}  on Message(m) as reply {{
    let a = think<Text>(Context(role))?
    send(person, a)?
  }}"
    ));
    let text = text.replace("role \"Be kind.\"", line);
    let program = try_compile(&text, &dir).unwrap();
    // The program keeps what it read. A later change needs a new compile.
    std::fs::write(&file, "Something else").unwrap();
    let b = Bench::new("role-run", &agent("  on Message(m) {}"));
    b.handle().replace(program).unwrap().unwrap();
    b.tell("hi");
    assert_eq!(b.texts(), ["answer to: Help ann. {not a name} }"]);
}

#[test]
fn a_role_file_cannot_come_from_outside() {
    let dir = folder("role-escape");
    let project = dir.join("project");
    std::fs::create_dir_all(project.join("sub")).unwrap();
    std::fs::write(dir.join("secret.txt"), "secret").unwrap();
    std::fs::write(project.join("real.txt"), "fine").unwrap();
    std::os::unix::fs::symlink(dir.join("secret.txt"), project.join("link.txt")).unwrap();
    std::os::unix::fs::symlink(&dir, project.join("up")).unwrap();
    std::os::unix::fs::symlink("real.txt", project.join("inner.txt")).unwrap();
    let absolute = dir.join("secret.txt").display().to_string();
    for path in [
        "../secret.txt",
        "sub/../../secret.txt",
        "../project/real.txt",
        "link.txt",
        "up/secret.txt",
        "up/project/../secret.txt",
        &absolute,
    ] {
        let got = role(&project, &format!("role file(\"{path}\")")).unwrap_err();
        assert!(got.contains("leaves the project"), "{path}: {got}");
        assert!(got.contains("test.kr:5:13"), "{got}");
    }
    for path in ["real.txt", "sub/../real.txt", "./real.txt", "inner.txt"] {
        role(&project, &format!("role file(\"{path}\")")).unwrap();
    }
}

#[test]
fn mistakes_in_role_files_are_errors() {
    let dir = folder("role-errors");
    std::fs::write(dir.join("a.txt"), "Help {name}").unwrap();
    std::fs::write(dir.join("broken.txt"), "Help\n{na me}").unwrap();
    std::fs::write(dir.join("bytes.txt"), [0xff, 0xfe]).unwrap();
    for (line, want) in [
        ("role file(\"none.txt\")", "There is no file `none.txt`"),
        ("role file(\"\")", "is empty"),
        ("role file(\".\")", "is not a file"),
        ("role file(\"a.txt\")", "uses `{name}`"),
        (
            "role file(\"a.txt\", name: person, other: person)",
            "never uses `{other}`",
        ),
        ("role file(\"a.txt\", nam: person)", "never uses `{nam}`"),
        ("role file(\"a.txt\", name: nobody)", "`nobody`"),
        ("role file(\"a.txt\", name: person, name: person)", "`name`"),
        ("role file(\"broken.txt\")", "Line 2"),
        ("role file(\"bytes.txt\")", "not plain UTF-8"),
    ] {
        let got = role(&dir, line)
            .err()
            .unwrap_or_else(|| panic!("accepted {line}"));
        assert!(got.contains(want), "{line}: {got}");
    }
}
