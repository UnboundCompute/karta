//! Where `karta` finds its program: in a file, or inside itself.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use karta::bundle::{self, Bundle};
use karta::check::compile_from;
use karta::diag::Source;
use karta::program::Program;
use karta::project::Project;
use karta::settings::Settings;
use karta::{ai, model};

type Loaded = (Program, Settings);

/// The program and the settings next to it.
pub fn load(path: &Path) -> Result<Loaded, String> {
    let source = source(path)?;
    let folder = folder(path);
    let settings = Settings::load(folder)?;
    let program = compile(&source, &Project::at(folder), &settings)?;
    Ok((program, settings))
}

/// Like `load`, for a program that is to do something.
pub fn load_to_run(path: &Path) -> Result<Loaded, String> {
    let (program, settings) = load(path)?;
    runs(path, &program)?;
    Ok((program, settings))
}

fn runs(path: &Path, program: &Program) -> Result<(), String> {
    match program.can_run() {
        true => Ok(()),
        false => Err(format!(
            "{} has no agent, so there is nothing to run. Add an `agent`, or run the file that \
             imports this one",
            path.display()
        )),
    }
}

/// The program as a drawing. Mistakes are shown instead, as in `karta check`.
pub fn show(path: &Path) -> Result<String, String> {
    let (program, _) = load(path)?;
    let drawn = karta::show::draw(&source(path)?, &Project::at(folder(path)));
    Ok(drawn + &karta::show::can_do(&program))
}

fn folder(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if p != Path::new("") => p,
        _ => Path::new("."),
    }
}

fn source(path: &Path) -> Result<Source, String> {
    let shown = path.display();
    let bytes = std::fs::read(path).map_err(|e| format!("Cannot read {shown}: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{shown} is not plain UTF-8 text"))?;
    Ok(Source {
        name: shown.to_string(),
        text,
    })
}

fn compile(source: &Source, project: &Project, settings: &Settings) -> Result<Program, String> {
    let program = compile_from(source, project, settings).map_err(|errors| {
        let n = errors.len();
        let plural = if n == 1 { "" } else { "s" };
        format!("{}\n{n} mistake{plural} found", source.render_all(&errors))
    })?;
    // The settings are for the program that uses a file without an agent.
    if program.can_run() {
        settings.check(&program)?;
    }
    Ok(program)
}

/// A program that came out of this very file.
pub struct Built {
    pub name: String,
    bundle: Bundle,
    folder: PathBuf,
}

/// What `karta build` put into the file that runs now.
pub fn inside() -> Result<Option<Built>, String> {
    let Ok(path) = std::env::current_exe() else {
        return Ok(None);
    };
    // A link to the file may lie elsewhere, but its settings lie next to the file.
    let path = path.canonicalize().unwrap_or(path);
    let Some(bundle) = bundle::find(&path)? else {
        return Ok(None);
    };
    Ok(Some(Built {
        name: bundle.name.clone(),
        bundle,
        folder: folder(&path).into(),
    }))
}

impl Built {
    /// The program is checked again, because other settings may give its values other types.
    pub fn load(self) -> Result<Loaded, String> {
        let b = self.bundle;
        let files = Arc::new(b.files);
        let settings = Settings::load_or(&self.folder, b.config.as_deref(), files)?;
        let source = Source {
            name: b.name,
            text: b.text,
        };
        let program = compile(&source, &Project::inside(b.texts), &settings)?;
        Ok((program, settings))
    }
}

pub fn build(path: &Path, out: &Path) -> Result<(), String> {
    let source = source(path)?;
    let folder = folder(path);
    let settings = Settings::load(folder)?;
    let project = Project::at(folder);
    let program = compile(&source, &project, &settings)?;
    runs(path, &program)?;
    let used = project.used();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut bundle = Bundle {
        name: name.into_owned(),
        text: source.text,
        config: Some(settings.text().to_string()).filter(|t| !t.is_empty()),
        texts: used.texts,
        ..Bundle::default()
    };
    if let Some((name, _)) = &settings.certificates {
        let path = folder.join(name);
        let bytes = std::fs::read(&path).map_err(|e| format!("Cannot read {name}: {e}"))?;
        bundle.files.insert(name.clone(), bytes);
    }
    for file in used.files {
        // It may also be one that appears only while the program runs.
        match ai::read_bytes(folder, &file) {
            Ok((_, bytes)) => drop(bundle.files.insert(file, bytes)),
            Err(why) => println!("Not inside: {why}."),
        }
    }
    let karta = std::env::current_exe().map_err(|e| format!("Cannot find karta itself: {e}"))?;
    bundle::build(&karta, &bundle, out)?;

    let shown = out.display();
    println!(
        "Built {shown} from {}. It runs on {} with {}, like this karta. For another system, \
         build it with the karta of that system.",
        path.display(),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let mut inside = vec![bundle.name.clone()];
    inside.extend(bundle.texts.into_keys());
    inside.extend(bundle.files.into_keys());
    if bundle.config.is_some() {
        inside.push("config.yaml, unless there is one next to the built file".into());
    }
    println!("Inside: {}", inside.join(", "));
    let models = model::used(&program, &settings);
    let names = models.iter().filter_map(|m| m.key.as_ref());
    let mut names: Vec<&String> = names.chain(&program.outside.secrets).collect();
    names.sort();
    names.dedup();
    if !names.is_empty() {
        let names: Vec<&str> = names.into_iter().map(String::as_str).collect();
        println!("From the environment: {}", names.join(", "));
    }
    Ok(())
}
