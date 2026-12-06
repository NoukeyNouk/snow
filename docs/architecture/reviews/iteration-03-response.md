# Обработка независимого ревью D02

Координатор, 2026-12-07. [Исходное ревью](iteration-03.md) выполнено одним независимым gpt-6.2-sol/high до исправлений. Его line anchors относятся к прежнему рабочему дереву; ниже ссылки на исправленную реализацию. Повторного независимого прохода не проводилось. Все P0/P1 обработаны в коде, P2 также исправлены; реальное исполнение привилегированной части ещё требует VM.

| Замечание | Изменение | Проверка / оставшаяся граница |
|---|---|---|
| P0: chmod после chown и аварийный socket | [run_daemon](../../../src/daemon/linux.rs#L1100) делает chmod0600 до chown; под singleton lock принимает stale socket owner UID или промежуточный root UID в root-owned runtime dir, другие типы/UID отвергает | Порядок проверен координатором; штатный bounded-capability unit проверять в VM |
| P1: mount lifecycle и crash ns-add/marker | [Controller unit](../../../packaging/systemd/snow-clientd.service) сохраняет host mount namespace. [Backend](../../../src/daemon/linux.rs#L426) пишет durable intent случайного имени до создания; pending intent допускает только собственный пустой backing file либо network nsfs с единственным lo, затем фиксирует dev/ino | [FD type test](../../../src/daemon/linux.rs) отличает net/mount/обычный FD. Crash points, restart и ExecStopPost — VM, filesystem sandbox controller сознательно отсутствует |
| P1: stale autoconnect | [AutoConnect](../../../src/daemon/mod.rs#L395) условен по expected_generation, Idle, wanted и manual_stop в serial controller; watcher больше не отправляет обычный Connect | Регрессия Status → Disconnect → AutoConnect не получает grant; manual Connect снимает stop |
| P1: closing logind и новый login | [login_sessions](../../../src/daemon/linux.rs#L185) проверяет State/Class/User; epochs включают boot ID/session ID/TimestampMonotonic. [refresh_sessions](../../../src/daemon/mod.rs#L350) отличает новый login, удаление одной сессии и ошибку DBus; stop хранится через restart | Проверены closing/служебный класс/чужой UID, пропущенный logout/login, две сессии, DBus error. Реальный logout/linger — VM |
| P1: root ip netns exec auto-binds | [ns_command](../../../src/daemon/linux.rs#L556) делает только setns validated FD для nft/sysctl. Probe/launch отдельно bind-mount одного [проверенного DNS FD](../../../src/daemon/linux.rs#L531); произвольный каталог /etc/netns больше не обходится | Нет вызова ip netns exec в production. Конфликт resolver tree и mount visibility — VM |
| P1: serial stall | [Frame reader/writer](../../../src/daemon/mod.rs#L470) имеют абсолютные 2s на приём и 2s на отправку; нет пользовательской очереди/пула соединений. [Launch](../../../src/daemon/linux.rs#L941) ждёт exec в одном worker не более2s; новый worker до завершения старого запрещён. После cwd проверяется deadline, поздний Child убивается worker | Slow-trickle regression и delayed-exec test пройдены. Worker может оставаться на зависшей ФС, но serial controller освобождается; timeout не доказывает отсутствия краткого исполнения. VM должна измерить Disconnect при stalled launch |
| P2: устаревшие groups | Launch заново читает локальные passwd/group до fork каждого запроса | Идентичность реально проверять после отзыва supplementary group в VM; NSS-учётные записи не поддерживаются |
| P2: IPC override / рост pins | [Production Client](../../../src/daemon/mod.rs#L563) привязан к /run/snow-client, environment override удалён. Новые [pins ограничены16](../../../src/daemon/mod.rs#L250) при неизвестном закрытии | Проверены Busy до stop, освобождение после stop, предел pins и размер status. Прямое изменение своего каталога владельцем остаётся вне Store-инварианта |
| P2: root config check | [ExecStartPre](../../../packaging/systemd/snow-client-engine@.service) проверяет credential под engine UID, root parser command удалена | Синтетические полные конфиги приняты sing-box1.14.8; UID/caps pre-start процесса — VM |
| P2: смена owner / чужой engine account | [Install](../../../src/install.rs#L106) отвергает смену owner, existing engine требует root-private engine-identity.json и отдельной UID/GID/nologin identity | Есть parser regression owner identity. Повторная установка и аварийный partial install — VM; административная миграция пока отсутствует, после неполного useradd/identity publish нужен разбор администратором |

## Выполненные проверки

- 46 Rust-тестов: 21 unit controller/Linux/install, 2 backend/config, 7 CLI, 8 import, 8 Store. 4 PTY-теста.
- cargo fmt --check, cargo clippy --locked --all-targets -- -D warnings, cargo build --locked --release.
- sing-box check четырёх полных синтетических конфигов: Hysteria2, VLESS TLS/TCP, REALITY/Vision, TLS/WebSocket. Это только config parsing, не соединение.
- systemd-analyze verify трёх временных unit-копий: путь ExecStart заменён на собранный binary, EnvironmentFile на /dev/null, user UID подставлен числом. Копии прошли; install/start не выполнялись.
- Проверка локальных ссылок/line bounds и git diff --check перед интеграцией. Тексты владельца, прежние исследовательские отчёты и внешняя рабочая копия не изменялись.

## Осталось доказать

[План одноразовой VM](../testing/daemon-vm.md) подготовлен отдельным gpt-6-luna/high без выполнения испытаний. Здесь нет QEMU/virt-install, VM не запускалась. Kernel TUN move, gVisor address=[], nft lease, реальный TCP/UDP/DNS/handshake, capabilities, crash recovery, logout/linger и NSS resolve остаются not run. Bind resolv.conf не изолирует host NSS resolve/GUI IPC; это граница Q7, отражённая в CONTRACTS и README.

Технический ADR-005 остаётся Proposed. Код пригоден для следующей стендовой проверки, не объявлен сетевым выпуском или завершением MVP. По указанию владельца после завершения этой задачи работа приостанавливается; установка и следующая функциональность не начинаются.

Основание проверки системных предпосылок: [systemd execution/mount namespaces](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html), [logind D-Bus session properties](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.login1.html), [NS_GET_NSTYPE](https://man7.org/linux/man-pages/man2/ioctl_nsfs.2.html). Поведение установленного экземпляра эти источники не подтверждают.
