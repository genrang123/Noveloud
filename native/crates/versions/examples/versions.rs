use anyhow::{Context, Result, bail, ensure};
use reader_versions::{DemoVersions, DraftChapter, ExportScope, Mutation};
use std::{env, fs, path::Path};

const USAGE: &str = "versions <demo-library> <command>\n\
    projects\n\
    project-create <active-project>\n\
    project-switch <active-project> <target>\n\
    project-main <active-project> <target>\n\
    volumes <active-project> <volume>\n\
    volume-create <active-project> <volume>\n\
    volume-switch <active-project> <volume> <target>\n\
    volume-main <active-project> <volume> <target>\n\
    append <active-project> <fixture.txt>\n\
    recover-appends <active-project>\n\
    archive <active-project> <en|vi> <all|volume-number>";

fn main() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() || args == ["--help"] {
        println!("{USAGE}");
        return Ok(());
    }
    ensure!(args.len() >= 2, "{USAGE}");
    let demo = DemoVersions::open(Path::new(&args[0]))?;
    let number = |i: usize| -> Result<i64> { Ok(args.get(i).context(USAGE)?.parse()?) };
    match (args[1].as_str(), args.len()) {
        ("projects", 2) => println!("{:#?}", demo.project_runs()?),
        ("project-create", 3) => print(demo.create_project_run(number(2)?)?),
        ("project-switch", 4) => print(demo.switch_project_run(number(2)?, number(3)?)?),
        ("project-main", 4) => print(demo.set_main_project_run(number(2)?, number(3)?)?),
        ("volumes", 4) => println!("{:#?}", demo.volume_runs(number(2)?, number(3)?)?),
        ("volume-create", 4) => print(demo.create_volume_run(number(2)?, number(3)?)?),
        ("volume-switch", 5) => {
            print(demo.switch_volume_run(number(2)?, number(3)?, number(4)?)?)
        }
        ("volume-main", 5) => {
            print(demo.set_main_volume_run(number(2)?, number(3)?, number(4)?)?)
        }
        ("append", 4) => {
            let source = Path::new(&args[3]);
            let name = source
                .file_name()
                .and_then(|value| value.to_str())
                .context("Invalid source filename")?;
            let title = source
                .file_stem()
                .and_then(|value| value.to_str())
                .context("Invalid source title")?;
            let text = fs::read_to_string(source)?;
            let draft = DraftChapter {
                title: title.into(),
                text: text.clone(),
                included: true,
            };
            print(demo.append_volume(number(2)?, name, &text, &[draft])?);
        }
        ("recover-appends", 3) => println!(
            "Recovered {} manifest(s)",
            demo.recover_appends(number(2)?)?
        ),
        ("archive", 5) => {
            let scope = if args[4] == "all" {
                ExportScope::All
            } else {
                ExportScope::Volume(number(4)?)
            };
            print(demo.archive_export(number(2)?, &args[3], scope)?);
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

fn print<T: std::fmt::Debug>(mutation: Mutation<T>) {
    println!("{mutation:#?}");
}
