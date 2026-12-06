mod terminal;
use snow_client::{
    error::Error,
    import::{MAX_URI_BYTES, parse_uri},
    model::ProfileSummary,
    store::Store,
};
use std::{
    env,
    io::{self, BufRead, IsTerminal, Read, Write},
    path::PathBuf,
    process::ExitCode,
};
use uuid::Uuid;

const HELP: &str = "Snow Client — каталог профилей (сеть ещё не реализована)

snow-client [--data-dir PATH] tui
snow-client [--data-dir PATH] profiles list
snow-client [--data-dir PATH] profiles import [--name NAME]
snow-client [--data-dir PATH] profiles rename ID REVISION NAME
snow-client [--data-dir PATH] profiles replace ID REVISION
snow-client [--data-dir PATH] profiles remove ID REVISION
snow-client [--data-dir PATH] profiles select ID REVISION
snow-client [--data-dir PATH] status

URI вводится скрыто в терминале либо читается из stdin. Не передавайте ключ в argv.
REVISION берётся из списка профилей и защищает изменения от устаревшей команды.
Выбор профиля сохраняет предпочтение, но не подключает VPN.
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}: {}", e.code(), e);
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), Error> {
    let mut args: Vec<String> = env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| Error::InvalidInput))
        .collect::<Result<_, _>>()?;
    let custom = if args.first().is_some_and(|s| s == "--data-dir") {
        if args.len() < 2 {
            return Err(Error::InvalidInput);
        }
        let path = PathBuf::from(&args[1]);
        args.drain(..2);
        Some(path)
    } else {
        None
    };
    if args.is_empty() || args == ["--help"] || args == ["help"] {
        print!("{HELP}");
        return Ok(());
    }
    if args == ["--version"] {
        println!("snow-client {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let command: Vec<_> = args.iter().map(String::as_str).collect();
    if matches!(
        command.first(),
        Some(&"connect" | &"disconnect" | &"launch")
    ) {
        return Err(Error::NetworkUnavailable);
    }
    // Reject unknown commands/argv (including URI arguments) before opening storage.
    let valid = matches!(
        command.as_slice(),
        ["tui"]
            | ["status"]
            | ["profiles", "list"]
            | ["profiles", "import"]
            | ["profiles", "import", "--name", _]
            | ["profiles", "rename", _, _, _]
            | ["profiles", "replace" | "remove" | "select", _, _]
    );
    if !valid {
        return Err(Error::Unsupported);
    }
    terminal::install_cleanup()?;
    let path = custom.map(Ok).unwrap_or_else(default_data_dir)?;
    let store = Store::open(path)?;
    match command.as_slice() {
        ["profiles", "list"] => print_json(&store.list()?),
        ["profiles", "import"] => import_profile(&store, None),
        ["profiles", "import", "--name", name] => import_profile(&store, Some((*name).to_owned())),
        ["profiles", "rename", id, rev, name] => {
            store.rename(parse_id(id)?, revision(rev)?, (*name).to_owned())
        }
        ["profiles", "replace", id, rev] => {
            store.replace(parse_id(id)?, revision(rev)?, parse_uri(&read_secret()?)?)
        }
        ["profiles", "remove", id, rev] => store.remove(parse_id(id)?, revision(rev)?),
        ["profiles", "select", id, rev] => store.select(parse_id(id)?, revision(rev)?),
        ["status"] => {
            let selected = store.list()?.into_iter().find(|p| p.selected).map(|p| p.id);
            print_json(
                &serde_json::json!({"network": "not_implemented", "selected_profile": selected, "message": "Доступен каталог профилей. Подключение и запуск через VPN ещё не реализованы."}),
            )
        }
        ["tui"] => tui(&store),
        _ => Err(Error::Unsupported),
    }
}

fn default_data_dir() -> Result<PathBuf, Error> {
    let base = match env::var_os("XDG_DATA_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => PathBuf::from(env::var_os("HOME").ok_or(Error::UnsafeStorage)?).join(".local/share"),
    };
    if !base.is_absolute() {
        return Err(Error::UnsafeStorage);
    }
    Ok(base.join("snow-client"))
}

fn print_json(value: &impl serde::Serialize) -> Result<(), Error> {
    let out = serde_json::to_string_pretty(value).map_err(|_| Error::Storage)?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{out}")
        .and_then(|_| stdout.flush())
        .map_err(|_| Error::Storage)
}

fn import_profile(store: &Store, name: Option<String>) -> Result<(), Error> {
    let summary = store.import(parse_uri(&read_secret()?)?, name)?;
    print_json(&summary).map_err(|_| Error::OutputAfterCommit)
}

fn parse_id(value: &str) -> Result<Uuid, Error> {
    Uuid::parse_str(value).map_err(|_| Error::InvalidInput)
}
fn revision(value: &str) -> Result<u64, Error> {
    value
        .parse()
        .ok()
        .filter(|v| *v > 0)
        .ok_or(Error::InvalidInput)
}

fn read_secret() -> Result<String, Error> {
    if io::stdin().is_terminal() {
        return terminal::read_secret();
    }
    let mut secret = String::new();
    io::stdin()
        .lock()
        .take(MAX_URI_BYTES as u64 + 3)
        .read_to_string(&mut secret)
        .map_err(|_| Error::InvalidInput)?;
    if secret.ends_with('\n') {
        secret.pop();
        if secret.ends_with('\r') {
            secret.pop();
        }
    }
    if secret.len() > MAX_URI_BYTES {
        return Err(Error::Limit);
    }
    Ok(secret)
}

fn prompt(label: &str) -> Result<String, Error> {
    print!("{label}");
    io::stdout().flush().map_err(|_| Error::Storage)?;
    let mut value = String::new();
    if io::stdin()
        .lock()
        .take(1025)
        .read_line(&mut value)
        .map_err(|_| Error::InvalidInput)?
        == 0
    {
        return Err(Error::InvalidInput);
    }
    if value.len() > 1024 {
        return Err(Error::Limit);
    }
    Ok(value.trim_end_matches(['\r', '\n']).to_owned())
}

fn rows(store: &Store) -> Result<Vec<ProfileSummary>, Error> {
    let profiles = store.list()?;
    if profiles.is_empty() {
        println!("Профилей нет. Выберите «Импорт», чтобы добавить первый ключ.");
    }
    for (i, p) in profiles.iter().enumerate() {
        println!(
            "{}. {}{} — {} {}:{} (ревизия {})",
            i + 1,
            if p.selected { "[выбран] " } else { "" },
            p.name,
            p.protocol,
            p.server,
            p.port,
            p.revision
        );
    }
    Ok(profiles)
}

fn choose(store: &Store) -> Result<ProfileSummary, Error> {
    let profiles = rows(store)?;
    let index: usize = prompt("Номер профиля: ")?
        .parse()
        .map_err(|_| Error::InvalidInput)?;
    profiles
        .get(index.checked_sub(1).ok_or(Error::NotFound)?)
        .cloned()
        .ok_or(Error::NotFound)
}

fn tui(store: &Store) -> Result<(), Error> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(Error::Unsupported);
    }
    println!(
        "Snow Client — профили\nСетевой backend ещё не реализован: VPN не подключается, приложения не запускаются."
    );
    rows(store)?;
    loop {
        println!(
            "\n1 Список   2 Импорт   3 Выбрать профиль   4 Переименовать\n5 Заменить ключ   6 Удалить   0 Выход"
        );
        let action = prompt("> ")?;
        let result = match action.as_str() {
            "0" => return Ok(()),
            "1" => rows(store).map(|_| ()),
            "2" => (|| {
                let parsed = parse_uri(&read_secret()?)?;
                let name = prompt("Имя (Enter — из ключа): ")?;
                store.import(parsed, (!name.is_empty()).then_some(name))?;
                Ok(())
            })(),
            "3" => (|| {
                let p = choose(store)?;
                store.select(p.id, p.revision)?;
                println!("Предпочтение сохранено. Это не активное VPN-подключение.");
                Ok(())
            })(),
            "4" => (|| {
                let p = choose(store)?;
                store.rename(p.id, p.revision, prompt("Новое имя: ")?)
            })(),
            "5" => (|| {
                let p = choose(store)?;
                store.replace(p.id, p.revision, parse_uri(&read_secret()?)?)
            })(),
            "6" => (|| {
                let p = choose(store)?;
                if prompt("Удалить? Введите yes: ")? == "yes" {
                    store.remove(p.id, p.revision)?;
                }
                Ok(())
            })(),
            _ => Err(Error::InvalidInput),
        };
        if let Err(error) = result {
            eprintln!("{}: {}", error.code(), error);
        }
    }
}
