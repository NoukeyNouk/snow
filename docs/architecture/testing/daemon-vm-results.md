# D03: фактическая проверка сервиса в VM

Дата: 2026-12-07. Код клиента: **01d4524**, Rust release binary SHA256 `1f260e23e660a60edc54f94287b05375a2092860caca6ea807836bbd56640725`. Обе установленные копии binary внутри VM совпали с этим SHA256. После последнего исправления заново выполнены полные базовые прогоны VLESS и Hysteria2, lifecycle и отдельные security/failure проверки. Все завершились exit0. Это результат конкретного стенда, не выпуск всего MVP и не доказательство отсутствия утечек во всех условиях.

## Стенд

- QEMU11.1.4/KVM, 2 vCPU, 2GiB RAM, отдельный QCOW2 overlay16GiB. User-mode NAT, SSH forward только 127.0.0.1:22185; без shared folders, tap/bridge и agent forwarding. Host root/systemd/netns/nft и действующий VPN не изменялись.
- Официальный `Arch-Linux-x86_64-cloudimg-20261201.633489.qcow2`, SHA256 `5f4797b16fa8a3eb8a0fcb1bb14ba779e5f229122a23c605715ad43a4d57f361`. Проверены SHA256 и GPG CI-подпись ключом из [официального arch-boxes](https://github.com/archlinux/arch-boxes#releases). Пакеты QEMU и дополнительных libraries распакованы локально после GPG-проверки; на хост не установлены.
- Guest после обновления и перезагрузки: Linux7.3.7-arch1-1, systemd262.2-1, sing-box1.14.8-1 (`with_gvisor,with_quic,with_utls`), nftables1.1.7-3, iproute2 7.3.0-1, curl8.23.0-2.
- Owner `snow-test` UID/GID2000. Отдельный engine account, штатные installed units и bounding sets. Тестовые VLESS/TLS и Hysteria2 servers слушают только loopback VM, CA установлен только в VM; сертификат проверяется штатно, insecure отсутствует. HTTPS204 действительно получен с gstatic через production probe. Дополнительные TCP/UDP echo endpoints работают внутри VM.
- После `pacman -Syu` необходим reboot: первая попытка до него не имела модулей старого загруженного ядра. Этот отказ стенда не засчитан как дефект клиента.

## Выявленные дефекты и исправления

1. Production probe D02 не мог bind-mount DNS: `mount('/proc/self/fd/N', ..., MS_BIND)` после unshare возвращал EINVAL, поскольку FD сохранял mount прежнего namespace. Root manual TUN traffic уже работал, но штатный connect честно оставался Isolated. [bind_dns](../../../src/daemon/linux.rs#L291) теперь создаёт detached file mount через open_tree до unshare, затем делает mount propagation private и move_mount в ребёнке. Нужен Linux≥5.2; ошибка запрещает exec/grant, pathname fallback отсутствует.
2. `ip -n` тоже выполняет bind_etc. В VM воспроизведён mount синтетического `/etc/netns/NS/os-release` на `/etc/os-release` дочернего ip. [interfaces_with](../../../src/daemon/linux.rs#L657) и IP-настройка теперь используют setns проверенного FD + обычную команду ip. Для pending creation query используется уже проверенный handle, без рекурсии ownership. Финальная strace production connect увидела detached DNS mount и **не увидела** посторонний os-release bind. Перенос TUN через IFLA_NET_NS_FD сохранён.

[Независимое ревью](../reviews/iteration-04.md) не нашло блокеров в этих исправлениях; [обработка замечаний](../reviews/iteration-04-response.md) связывает статический аудит и последующие runtime результаты. Изменения диагностических стадий/таймаутов ip отмечены отдельно: ns_run ограничен3s, spawn/timeout может сообщить Engine вместо прежнего Namespace; при ошибке открытие отменяется.

## Результаты

| Проверка | Фактический результат |
|---|---|
| Первый start штатного daemon / connect | Root unit запускается под своим bounding set. На свежем boot marker отсутствовал; создание namespace и pending→identity recovery path завершились. VLESS/TLS и Hysteria2 получили Ready через настоящий HTTPS204 |
| Application datapath | Для обоих протоколов launch прошёл TCP HTTP, UDP echo и UDP DNS@9.9.9.9. Root IPv4 source приложения в TUN — из172.31.255.0/30; дополнительных egress интерфейсов app netns нет |
| Identity / FD / DNS mount | UID/GID2000, NNP1, effective/permitted/inheritable/ambient capabilities0; только FD0/1/2→/dev/null. Network/mount namespaces отличаются от исходных. Resolver dev/inode совпадает с проверенным source; исходный resolver mount VM не изменился |
| Capability bounding | У app CapBnd=`0x2010c1` сохраняется от controller; это потолок, действующие capabilities0 и NNP1. У engine effective/bounding=`0x1000` (только NET_ADMIN), отдельный UID. Пустой app bounding set не заявляется |
| Stop | В последних полных прогонах VLESS278ms, Hy2 282ms до подтверждения CLI. Процесс приложения остался жив, следующие12 TCP/UDP samples были отрицательными. Это единичные наблюдения, не SLA |
| Kernel lease | При SIGSTOP controller, живом engine и заранее подтверждённом TCP/UDP в текущем ns inode доступ закрылся без monitor. Последний успешный sample: VLESS10.794s, Hy2 10.589s после freeze (grant был раньше freeze). Samples после верхней границы12.5s отрицательные; после SIGCONT свежие TCP/UDP восстановились |
| Profile pin / switch / restart | Удаление активного UUID вернуло Busy, после stop pins пусты. Неработающий B вернул ошибку с rolled_back=true и Ready прежнего snapshot. Restart сохранил ns inode и приложение, повторный connect восстановил трафик |
| Login / linger | Watcher сохранил подтверждённый manual stop6s. Новый login дал autoconnect. После первого из двух logout оставшаяся точная сессия и свежий TCP/UDP сохранились. После последнего logout eligible sessions пусты, Linger=yes и user manager жив, controller Idle, приложение живо без новых TCP/UDP |
| Daemon crash | SIGKILL сменил MainPID; watcher восстановил Ready за7.472s в финальном прогоне. Наблюдался интервал отказа, ns inode/приложение сохранились, новый generation/health и свежий TCP/UDP после crash+12.5s исключили принятие старой lease за восстановление |
| Engine crash | Новый engine, прежний controller, наблюдаемый интервал отказа, затем Ready и свежий TCP/UDP за10.747s в этом прогоне |
| Slow IPC | Незавершённый поток байтов не продлевал deadline бесконечно: параллельный disconnect подтвердился за1.99s |
| Ownership / collisions | Другой UID не подключился к socket0600, root launch отклонён. Дополнительная группа появилась и исчезла в следующих launch без рестарта демона. Чужой host TUN отказан и сохранён с прежним ifindex. Resolver directory0777 отказана. Install с другим owner UID отказан, назначение не изменилось |
| NSS Q7 | getaddrinfo работает; strace запущенного приложения увидела Unix-сокет `/run/systemd/resolve/io.systemd.Resolve`. Bind resolv.conf не изолирует этот host resolver. Это подтверждённая граница Q7, а не доказательство прохождения системного NSS через TUN |
| IPv6 | Подключение приложения к публичному IPv6 адресу вернуло errno99. Независимый dual-stack endpoint capture не делался; полное доказательство отсутствия IPv6 leak не заявляется |

Сырые логи, ключи, CA, профили, диски и status остаются в приватном игнорируемом target/vm. В Git — код проверок и этот обезличенный отчёт. [Инструменты и воспроизведение](../../../scripts/vm/README.md).

## Покрытие полной матрицы

[VM-01/02/05/07/08/09/10/13/14](daemon-vm.md) выполнены в описанных выше границах. Для VM-03/04/06/11/12/15/16/17/18 есть частичные результаты, а не закрытие всех вариаций. Не выполнены все аварийные точки между intent/add/marker/TUN move, искусственный closing session scope, last logout без linger как отдельный кейс, power loss, смена DNS-ответа/кеша, pre-start PID/cap capture, реальный stalled FUSE launch, GUI/portal совместимость, независимый endpoint pcap и WAN packet-loss сценарии. REALITY/Vision/WS/Salamander handshake в этой VM не проверялись. Split/direct/block/DNS-правила ещё не перенесены.

На основном хосте сервис не установлен и не запущен. VM штатно выключена, QEMU завершился после испытаний; дальнейшая host-установка требует отдельного явного задания по правилам проекта. ADR-005 остаётся Proposed, временные бюджеты требуют серии измерений и решения владельца.
