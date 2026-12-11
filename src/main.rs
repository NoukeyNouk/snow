mod terminal;
use snow_client::{
    daemon::{Client, Phase, Request, Status},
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

const HELP: &str = "Snow Client — профили и управление подключением

snow-client [--data-dir PATH] tui
snow-client [--data-dir PATH] profiles list
snow-client [--data-dir PATH] profiles import [--name NAME]
snow-client [--data-dir PATH] profiles rename ID REVISION NAME
snow-client [--data-dir PATH] profiles replace ID REVISION
snow-client [--data-dir PATH] profiles remove ID REVISION
snow-client [--data-dir PATH] profiles select ID REVISION
snow-client [--data-dir PATH] status
snow-client [--data-dir PATH] connect [ID [REVISION]]
snow-client [--data-dir PATH] split on|off|status
snow-client disconnect
snow-client launch -- PROGRAM [ARG...]
snow-client launch -f|--foreground -- PROGRAM [ARG...]
snow-client setup --owner-uid UID    (запустить службу после установки пакета)
snow-client install --owner-uid UID  (только администратор)
snow-client daemon --owner-uid UID  (служба systemd)
snow-client watch-session            (пользовательская служба)

URI вводится скрыто в терминале либо читается из stdin. Не передавайте ключ в argv.
REVISION берётся из списка профилей и защищает изменения от устаревшей команды.
Выбор сохраняет профиль для автоподключения; connect подключает сейчас.
По умолчанию launch работает в фоне. -f и --foreground передают ввод и вывод и ждут завершения.
";

fn main() -> ExitCode {
    let mut exit_code = ExitCode::SUCCESS;
    match run(&mut exit_code) {
        Ok(()) => exit_code,
        Err(e) => {
            eprintln!("{}: {}", e.code(), e);
            ExitCode::from(1)
        }
    }
}

fn run(exit_code: &mut ExitCode) -> Result<(), Error> {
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
    match command.as_slice() {
        ["daemon", "--owner-uid", uid] => {
            return snow_client::daemon::linux::run_daemon(parse_uid(uid)?);
        }
        ["daemon-cleanup", "--owner-uid", uid] => {
            return snow_client::daemon::linux::cleanup(parse_uid(uid)?);
        }
        ["setup", "--owner-uid", uid] => {
            return snow_client::install::setup_package(parse_uid(uid)?);
        }
        ["install", "--owner-uid", uid] => return snow_client::install::install(parse_uid(uid)?),
        ["watch-session"] => return watch_session(custom),
        ["disconnect"] => return show_reply(Client::default().request(Request::Disconnect)?),
        ["launch", "-f" | "--foreground", "--", argv @ ..]
        | ["launch", "--", "-f" | "--foreground", argv @ ..] => {
            // The installed run-vpn wrapper inserts "--" before its arguments.
            *exit_code = ExitCode::from(Client::default().foreground(launch_request(argv, true)?)?);
            return Ok(());
        }
        ["launch", "--", argv @ ..] if !argv.is_empty() => {
            let request = launch_request(argv, false)?;
            return show_reply(Client::default().request(request)?);
        }
        ["launch"] => return Err(Error::InvalidInput),
        _ => (),
    }
    // Reject unknown commands/argv (including URI arguments) before opening storage.
    let valid = matches!(
        command.as_slice(),
        ["tui"]
            | ["status"]
            | ["split", "on" | "off" | "status"]
            | ["connect"]
            | ["connect", _]
            | ["connect", _, _]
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
        ["connect"] => connect(&store, None, None),
        ["connect", id] => connect(&store, Some(parse_id(id)?), None),
        ["connect", id, rev] => connect(&store, Some(parse_id(id)?), Some(revision(rev)?)),
        ["split", mode @ ("on" | "off")] => {
            store.set_split(*mode == "on")?;
            println!("Режим сохранён. Выполните snow-client connect для применения.");
            Ok(())
        }
        ["split", "status"] => store.with_profile(None, None, |p| {
            print_json(&serde_json::json!({"split_routing":p.split_routing,"revision":p.revision}))
        }),
        ["status"] => show_status(&store),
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
    println!("Snow Client — профили и подключение. Служба продолжает работать после закрытия TUI.");
    rows(store)?;
    loop {
        println!(
            "\n1 Список   2 Импорт   3 Выбрать профиль   4 Переименовать\n5 Заменить ключ   6 Удалить   7 Подключить выбранный\n8 Отключить   9 Состояние   10 Разделение трафика   0 Выход"
        );
        let action = prompt("> ")?;
        let result = match action.as_str() {
            "0" => return Ok(()),
            "7" => connect_reply(store, None, None).and_then(show_reply_tui),
            "8" => Client::default()
                .request(Request::Disconnect)
                .and_then(show_reply_tui),
            "9" => show_status_tui(),
            "10" => (|| {
                let enabled = store.with_profile(None, None, |p| Ok(!p.split_routing))?;
                store.set_split(enabled)?;
                println!(
                    "Разделение трафика {}. Пункт 7 применит режим.",
                    if enabled {
                        "включено"
                    } else {
                        "выключено"
                    }
                );
                Ok(())
            })(),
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

fn parse_uid(value: &str) -> Result<u32, Error> {
    value
        .parse()
        .ok()
        .filter(|uid| *uid > 0)
        .ok_or(Error::PermissionDenied)
}

fn connect(store: &Store, id: Option<Uuid>, rev: Option<u64>) -> Result<(), Error> {
    show_reply(connect_reply(store, id, rev)?)
}
fn show_reply(reply: snow_client::daemon::Reply) -> Result<(), Error> {
    print_json(&reply).map_err(|_| Error::ResultNotDisplayed)?;
    if let Some(error) = reply.error {
        Err(error)
    } else {
        Ok(())
    }
}
fn show_status(store: &Store) -> Result<(), Error> {
    let selected = store.list()?.into_iter().find(|p| p.selected).map(|p| p.id);
    let status = match Client::default().status() {
        Ok(s) => s,
        Err(Error::DaemonUnavailable) => Status::unavailable(),
        Err(e) => return Err(e),
    };
    print_json(
        &serde_json::json!({"network":status.phase,"selected_profile":selected,"daemon":status}),
    )
}
fn launch_request(argv: &[&str], foreground: bool) -> Result<Request, Error> {
    if argv.is_empty() {
        return Err(Error::InvalidInput);
    }
    // The peer is the unprivileged owner; root invocations are explicitly refused.
    if unsafe { libc::geteuid() } == 0 {
        return Err(Error::PermissionDenied);
    }
    let mut environment: Vec<(String, String)> = [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "PULSE_SERVER",
        "LANG",
        "LC_ALL",
        "PATH",
    ]
    .iter()
    .filter_map(|key| env::var(key).ok().map(|value| ((*key).to_owned(), value)))
    .collect();
    if foreground && let Ok(term) = env::var("TERM") {
        environment.push(("TERM".to_owned(), term));
    }
    let cwd = env::current_dir()
        .map_err(|_| Error::InvalidInput)?
        .into_os_string()
        .into_string()
        .map_err(|_| Error::InvalidInput)?;
    let argv = argv.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    snow_client::daemon::linux::validate_launch(&argv, &cwd, &environment)?;
    Ok(Request::Launch {
        argv,
        cwd,
        environment,
        foreground,
    })
}
fn watch_session(custom: Option<PathBuf>) -> Result<(), Error> {
    let uid = unsafe { libc::geteuid() };
    if uid == 0 {
        return Err(Error::PermissionDenied);
    }
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone())
        .map_err(|_| Error::Backend)?;
    let store = Store::open(custom.map(Ok).unwrap_or_else(default_data_dir)?)?;
    let client = Client::default();
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        let logged_in = snow_client::daemon::linux::logged_in(uid);
        if logged_in
            && let Ok(status) = client.status()
            && !status.manual_stop
            && status.phase == Phase::Idle
            && !status.wanted
        {
            let _ = store.with_profile(None, None, |profile| {
                let reply = client.request(Request::AutoConnect {
                    expected_generation: status.generation,
                    profile: Box::new(profile.clone()),
                })?;
                reply.error.map_or(Ok(()), Err)
            });
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    Ok(())
}

fn connect_reply(
    store: &Store,
    id: Option<Uuid>,
    rev: Option<u64>,
) -> Result<snow_client::daemon::Reply, Error> {
    store.with_profile(id, rev, |profile| {
        Client::default().request(Request::Connect {
            profile: Box::new(profile.clone()),
        })
    })
}
fn show_reply_tui(reply: snow_client::daemon::Reply) -> Result<(), Error> {
    display_status(&reply.status);
    if reply.status.rolled_back == Some(true) {
        println!("Новый сервер недоступен; прежнее соединение восстановлено.");
    }
    reply.error.map_or(Ok(()), Err)
}
fn show_status_tui() -> Result<(), Error> {
    match Client::default().status() {
        Ok(status) => {
            display_status(&status);
            Ok(())
        }
        Err(Error::DaemonUnavailable) => {
            display_status(&Status::unavailable());
            Ok(())
        }
        Err(e) => Err(e),
    }
}
fn display_status(status: &Status) {
    if status.phase == Phase::Ready && status.last_health_unix.is_none() {
        println!(
            "Активная проверка VPN отключена: доступность удалённого сервера не подтверждена."
        );
    }
    println!(
        "{}",
        match status.phase {
            Phase::DaemonUnavailable => "Демон не запущен. Установка и запуск описаны в README.",
            Phase::Idle => "Отключено. Сеть запущенных через VPN приложений закрыта.",
            Phase::Preparing => "Подготавливается подключение; трафик приложений закрыт.",
            Phase::Checking => "Проверяется туннель; трафик приложений закрыт.",
            Phase::Ready if status.full_tunnel => "Подключено. Полный туннель, IPv6 заблокирован.",
            Phase::Ready => "Подключено. Разделение block/proxy/direct, IPv6 заблокирован.",
            Phase::Isolated =>
                "Туннель недоступен. Трафик приложений закрыт; демон восстанавливает связь.",
            Phase::IsolationUnknown =>
                "Закрытие сети не подтверждено. Новые запуски запрещены; проверьте службу.",
        }
    );
    if let Some(stage) = status.last_error {
        println!("Этап сбоя: {stage:?}");
    }
}
