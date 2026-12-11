# Snow Client

Snow Client — VPN для отдельных приложений на Arch Linux с терминальным меню и каталогом профилей. Базовые подключения VLESS/TLS и Hysteria2 проверены в отдельной Arch VM. [Результаты проверки](docs/architecture/testing/daemon-vm-results.md).

## Установка из GitHub Releases

Для Arch Linux x86_64 скачайте файл `snow-client-…-x86_64.pkg.tar.zst` из Assets нужной версии. [GitHub Releases](https://github.com/NoukeyNouk/snow/releases).

Откройте папку со скачанным пакетом в обычном терминале будущего владельца Snow. Если в папке несколько версий, укажите в команде точное имя файла. Pacman поставит клиент и зависимости из репозиториев Arch, включая sing-box. Команда `setup` назначит текущего пользователя владельцем и включит системную службу Snow.

```sh
sudo pacman -U ./snow-client-*-x86_64.pkg.tar.zst
sudo /usr/bin/snow-client setup --owner-uid "$(id -u)"
/usr/bin/snow-client tui
```

В меню импортируйте ключ VLESS или Hysteria2, выберите профиль и подключитесь. Для запуска приложения через Snow используйте `snow-client launch -- PROGRAM [ARG...]`. Пакет сохраняет существующие профили и работает рядом с Mega VPN, со своими службами и командой запуска. Если уже установлена вручную прежняя версия самого Snow, пакетная настройка остановится при обнаружении её системных unit-файлов. Для такой установки действуют [команды ручного обновления](#терминальный-запуск).

Для проверки скачанного файла сохраните рядом `SHA256SUMS` из того же релиза и выполните `sha256sum -c SHA256SUMS` перед установкой.

Чтобы включить автоподключение выбранного профиля при входе, выполните от владельца:

```sh
systemctl --user enable --now "snow-client-session@$(id -u).service"
```

Для обновления установите новый пакет через `sudo pacman -U` и выполните `sudo systemctl restart snow-clientd.service`. Перезапуск прерывает активное соединение Snow. После него подключите профиль через меню. Если включали автоподключение, перезапустите также `systemctl --user restart "snow-client-session@$(id -u).service"`.

## Запуск из исходников

Нужны Linux≥5.2, Rust/Cargo (объявленный минимум 1.89; проверено на 1.95). Зависимости зафиксированы в Cargo.lock. Никаких root-прав для каталога не требуется.

```sh
cargo build --locked
cargo run --locked -- tui
```

Меню позволяет управлять профилями, подключить выбранный профиль, отключиться и прочитать этап/причину сбоя. Выбор сохраняет предпочтение; подключение выполняется отдельной командой и требует установленного демона.

```sh
cargo run --locked -- profiles import --name 'Личный профиль'
cargo run --locked -- profiles list
cargo run --locked -- status
```

В терминале ключ запрашивается скрыто. Для автоматизации импорт читает **один URI из stdin**; не помещайте ключ в аргументы команды или shell history. Список и успешный результат импорта показывают только несекретное представление профиля.

Для изменения CLI использует UUID и ревизию из списка:

```text
snow-client profiles rename ID REVISION NAME
snow-client profiles replace ID REVISION
snow-client profiles select ID REVISION
snow-client profiles remove ID REVISION
```

`replace` читает новый ключ скрыто/из stdin, сохраняя имя и UUID. Устаревшая ревизия возвращает `revision_conflict`. `select` сохраняет предпочтение для autoconnect при login. Действующий snapshot не меняется от rename/replace; используемый UUID нельзя удалить до подтверждённого disconnect.

## Миграция с Mega VPN и откат

Эти команды предназначены для тех, кто хочет переключить службы Mega VPN на Snow на уже настроенной машине. Для обычной установки используйте [пакет](#установка-из-github-releases).

Из обычного пользовательского терминала:

```sh
./scripts/install-new.sh
```

Для возврата старого демона:

```sh
./scripts/restore-old.sh
```

Скрипты сами вызывают sudo; install сначала собирает binary и выбирает/импортирует профиль без root. Backup сохраняется вне проекта, при ошибке подключения нового выполняется откат. [Порядок, условия и команда отката без checkout](scripts/deploy/README.md). Эти скрипты на рабочей системе агентом не запускались.

## Подключение и установка в тестовой VM

Нужны systemd/logind, iproute2, nftables, curl, sysctl, useradd и sing-box с gVisor, QUIC и uTLS. Синтетические полные конфигурации приняты установленным sing-box **1.14.8**; этот же engine прошёл реальные базовые проверки в Arch VM. Другие версии и оставшиеся fault-сценарии требуют проверки по [плану VM](docs/architecture/testing/daemon-vm.md). На рабочем хосте установка и запуск не выполнялись.

Соберите binary и выполните следующие административные команды **в одноразовой VM**. UID 1000 — пример существующей локальной учётной записи владельца; замените его фактическим UID VM.

```sh
cargo build --locked --release
sudo ./target/release/snow-client install --owner-uid 1000
sudo systemctl enable --now snow-clientd.service
```

Install копирует binary/units, создаёт выделенную системную учётную запись engine и выполняет daemon-reload. Службы включает следующая явная команда. Root daemon имеет CAP_SYS_ADMIN для namespace/mount; engine — только CAP_NET_ADMIN. Существующий посторонний engine account и смена назначенного owner отклоняются; административная миграция пока не реализована. Не удаляйте runtime marker при живых приложениях.

Далее войдите в обычную logind-сессию назначенного владельца. Пользовательские команды выполняются без sudo:

```sh
snow-client profiles import --name 'Тестовый профиль'
snow-client profiles list
snow-client profiles select ID REVISION
snow-client connect
snow-client status
snow-client launch -- /usr/bin/firefox --new-instance
snow-client disconnect
```

`ID REVISION` заменяются данными из списка. Команда `snow-client connect ID REVISION` подключает профиль без смены предпочтения. Обычный `run-vpn PROGRAM [ARG...]` запускает приложение в фоне с вводом и выводом через `/dev/null`. Некоторые GUI-приложения передают запрос уже работающему процессу хоста, который сохраняет прежнюю сеть. Параметры отдельного экземпляра зависят от приложения.

### Терминальный запуск

Чтобы оставить команду в текущем терминале до её завершения, добавьте `-f` или `--foreground` перед именем программы.

```sh
run-vpn -f codex
snow-client launch -f -- codex
```

Режим передаёт stdin, stdout и stderr, поддерживает обычные перенаправления в файлы и каналы, возвращает код завершения программы и пересылает ей Ctrl+C. Программы, которым нужен собственный управляющий терминал или управление заданиями оболочки, требуют отдельной поддержки PTY.

В Snow, установленном вручную или через `install-new.sh`, флаг понимает существующая обёртка `run-vpn` после обновления обеих копий клиента и перезапуска демона. Выполните обновление из обычного терминала хоста. Для пакетной установки используйте обновление через [pacman](#установка-из-github-releases).

```sh
cargo build --locked --release
sudo install -m755 target/release/snow-client /usr/local/lib/snow-client/snow-client
sudo install -m755 target/release/snow-client /usr/local/bin/snow-client
sudo systemctl restart snow-clientd.service
snow-client connect
```

В Snow, установленном вручную или через миграцию, включите автоподключение из сеанса владельца:

```sh
systemctl --user daemon-reload
systemctl --user enable --now snow-client-session.service
```

До выбора профиля импортируйте и выберите его через TUI/CLI; watcher сам не открывает интерактивное окно настройки. TUI можно закрыть: демон продолжает мониторинг и восстановление. Disconnect подавляет автоматические попытки до ручного connect или нового login. Закрывающиеся и служебные logind-сессии не продлевают VPN; linger не заменяет login. Проверка polling, параметры задержек ещё не измерены.

Временное отключение активных HTTPS-проверок по запросу владельца:

```sh
/home/noukey/Documents/snow-client/scripts/set-probe.sh off
# Включить обратно:
/home/noukey/Documents/snow-client/scripts/set-probe.sh on
```

Запускайте от владельца в обычном host-терминале **вне run-vpn**: у приложений внутри VPN установлен NoNewPrivileges, поэтому sudo из них не работает. Скрипт обновляет обе копии binary, задаёт root systemd override `SNOW_CLIENT_DISABLE_PROBE=1` (on задаёт 0), перезапускает daemon и подключает выбранный профиль. В режиме off остаются контроль namespace, active engine, login и lease; HTTPS-запросов нет, доступность удалённого VPN-сервера не проверяется, отказ удалённого сервера сам по себе не отзовёт direct/DNS-допуск. `last_health_unix=null` и сообщение TUI явно показывают отсутствие подтверждённой удалённой проверки. Это временный режим; постоянный HTTP-клиент с reuse пока не реализован.

Разделение трафика использует шесть существующих `/var/lib/mega-vpn-rules/{block,proxy,direct}-{domain,ip}.srs` из старого клиента. Списки geosite/geoip уже включены в эти файлы; ключи и рабочий JSON для переноса не читаются. Сначала применяются доменные block → proxy → direct, затем resolve и IP block → proxy → direct, остаток идёт через proxy. DNS-политика повторяет legacy: block отвергается, proxy использует DoH через VPN, direct — прямой DoH. Поддержка DNS относится к обычному DNS внутри app namespace, не к собственному DoH приложения.

```sh
snow-client split on       # сохранить для выбранного профиля
snow-client connect        # применить, также при следующем автоподключении
snow-client split status   # сохранённый режим; активный — в status/full_tunnel
snow-client split off      # убрать все пользовательские правила и split DNS
snow-client connect
```

При ручной установке или после миграции с Mega VPN обновляйте обе копии binary и подготавливайте отсутствующие SRS одной командой (от обычного владельца):

```sh
/home/noukey/Documents/snow-client/scripts/update-new.sh
```

Скрипт собирает release из корня проекта независимо от текущего каталога, при пустом каталоге SRS компилирует публичный `../Mega_vpn/config/split.json`, затем через sudo устанавливает правила и обе копии binary (`/usr/local/lib/snow-client/snow-client`, `/usr/local/bin/snow-client`), перезапускает daemon, включает split и подключает выбранный профиль. Ключи/рабочий engine JSON не читает. Частично заполненный каталог SRS не перезаписывает. При полном комплекте использует существующие SRS. Только подготовка без служб: `scripts/update-new.sh --prepare-only target/split-prepared`; другой portable источник: `--policy PATH`. Новое приложение остаётся на Rust; Python используется только административным скриптом. Установщик первоначальной миграции не используется для обновления уже активного Snow.

Старая копия `/usr/local/bin/snow-client` может выдавать `corrupt_storage` после добавления нового поля профиля. Это само по себе не доказывает повреждение каталога: обновите обе копии, не удаляйте профили. [Установка двух binary](src/install.rs:215).

В TUI пункт 10 переключает режим, пункт 7 применяет его. Настройка отдельная для каждого профиля. При обновлении установщик сам включает её, если присутствуют все шесть SRS-файлов. Файлы должны быть обычными, без symlink/hardlink, доступны движку на чтение, принадлежать root/legacy sing-box и быть закрыты от записи группы/остальных. Отсутствие или небезопасные права дают этап Config; молчаливого перехода в full нет. Используются последние скомпилированные файлы: новый updater/editor пока не добавлен, старый timer остаётся замаскированным установщиком. Правила разделения проверены синтетически, без сетевых испытаний отключений по просьбе владельца.

Только приложения, запущенные командой launch, получают app namespace. Stop оставляет их открытыми с закрытым сетевым допуском. При неудачном переключении предпринимается возврат к прежнему snapshot. Namespace сохраняется до административной очистки; имена случайные, закреплены root marker. IPv6 выключен. По умолчанию используется полный туннель; опциональное разделение описано ниже. DNS через bind `resolv.conf` относится к обычному DNS; host D-Bus, NSS `resolve`, порталы и ранее открытые host sockets находятся за пределами расширенной изоляции Q7.

`status` показывает фазу, поколение, target/pins и этап ошибки без credentials; краткие переходы доступны в `journalctl -u snow-clientd.service`. При `operation_unconfirmed` результат команды неизвестен: сначала проверьте status/процессы. Не повторяйте Launch вслепую.

## Начальная совместимость импорта

| Формат | Поддерживаемый начальный набор |
|---|---|
| `hysteria2://`, `hy2://` | Password/userpass, IPv4/IPv6/domain, порт (по умолчанию 443), SNI, ALPN, Salamander |
| `vless://` | UUID и явный порт; TCP+TLS, TCP+REALITY, Vision только с TCP; WebSocket+TLS; SNI/ALPN/fingerprint; URI aliases REALITY `pbk`/`sid` |

Проверка сертификата обязательна. Неизвестные и повторные поля, `insecure=1`, plaintext VLESS, неподдерживаемые transport/flow/obfs отвергаются до сохранения. Будущие режимы добавляются отдельной стратегией и обезличенными тестами. Импорт подтверждает формат и локальную whitelist, **сетевое соединение с сервером ещё не проверяется**. Connect генерирует typed sing-box config; проверка config выполняется в отдельном engine unit.

Сырые authority/path проверяются до нормализации URL. Percent-encoded домены, лишний `@`, пустой явный порт и dot-segments пути отвергаются. Пустая парольная часть Hy2 userpass сохраняет двоеточие; у VLESS разделитель пароля запрещён. Фрагмент — необязательная метка: слишком длинная, управляющая/bidi-метка, URI или явный повтор credential заменяются безопасным локальным именем. Обычные метки сохраняются; `--name`/`replace` не зависят от длины фрагмента.

## Данные

По умолчанию каталог — `$XDG_DATA_HOME/snow-client`, либо `~/.local/share/snow-client`. Для отдельной рабочей области можно указать абсолютный путь:

```sh
cargo run --locked -- --data-dir /absolute/private/path tui
```

Каталог имеет права 0700, файлы 0600. `profiles.json` содержит нормализованные credentials и метаданные в одном приватном JSON-документе с версией формата; исходный URI не сохраняется. Его копия/backup также содержит секреты. Шифрования и zeroize памяти пока нет; права ОС не защищают от root и процессов того же UID.

`catalog.lock` сериализует операции. Изменение публикуется через fsync временного файла, atomic rename и fsync каталога. Ошибки небезопасных прав, symlink/hardlink, повреждённого файла или неизвестной версии блокируют работу без автоматического исправления. Ошибка `commit_uncertain` означает: файл заменён, долговечность записи не подтверждена; перед повтором нужно перечитать каталог.

Новые файлы/каталоги получают точные приватные права независимо от umask; права уже существующих объектов автоматически не исправляются. Родители новых компонентов пути синхронизируются до публикации. Если после сохранения импорта сломался stdout, ошибка `output_after_commit` явно сообщает, что профиль сохранён: не повторяйте импорт, сначала проверьте список. Неизвестные остатки temp после аварии автоматически не удаляются.

## Проверки

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
python3 tests/test_tui.py
```

Тесты используют только синтетические credentials и отдельные временные каталоги. Они не подключают VPN и не изменяют сеть. PTY-тесты проверяют скрытый ограниченный по объёму ввод и восстановление echo при завершении, Ctrl+C и SIGTERM; обработаны также SIGINT/SIGHUP. Неперехватываемый SIGKILL не даёт приложению выполнить очистку. Fake Backend и Unix-socket тесты покрывают controller, rollback, pins, UID, stale autoconnect, session epochs, deadlines и bounded launch. `sing-box check` проверяет только синтетические конфиги. Штатные units и базовый datapath проверены в [VM D03](docs/architecture/testing/daemon-vm-results.md); это не полная матрица совместимости или доказательство отсутствия всех утечек. [Ревью D03 и исправления](docs/architecture/reviews/iteration-04-response.md), [инструменты стенда](scripts/vm/README.md).

## Разработка

Gitflow: `main` — выпуски/исходная база, `develop` — интеграция, `feature/*` — вертикальные задачи. [Текущее состояние](docs/PROGRESS.md), [контракты](docs/CONTRACTS.md), [архитектура](docs/ARCHITECTURE.md).

Пакет собирается на Arch x86_64 с `base-devel`, `rust` и зависимостями из [PKGBUILD](packaging/arch/PKGBUILD). Запустите от обычного пользователя из корня проекта:

```sh
mkdir -p target/arch target/arch-build
(cd packaging/arch && BUILDDIR="$PWD/../../target/arch-build" PKGDEST="$PWD/../../target/arch" makepkg)
```

Ручной запуск GitHub Actions сохраняет пакет и контрольную сумму в Artifacts. Тег `v` с версией из `Cargo.toml`, отправленный после подготовки выпуска на `main`, запускает сборку, пробную установку и публикацию в GitHub Releases. [Workflow](.github/workflows/arch-release.yml).
