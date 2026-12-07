# План проверки D02 в одноразовой Arch Linux VM

**Статус:** полная плановая матрица; часть проверок выполнена в [D03](daemon-vm-results.md), остальные отмечены там отдельно.
**Область:** интеграционное подтверждение D02 на отдельной одноразовой VM после исправлений P0/P1 из [независимого ревью](../reviews/iteration-03.md). План не разрешает установку или запуск на рабочем хосте.

## Цель и границы

Проверить поведение установленного `snow-clientd`, systemd engine и app network namespace, которое нельзя подтвердить fake backend или статическим просмотром: IPv4 egress через proxy, блокировку IPv6, DNS, закрытие доступа по stop/logout/сбою, rollback, сохранность чужих ресурсов и ограничения detached launch. Контрактные значения lease 12 s и health interval 3 s — проверяемые настройки, не заранее принятые SLA.

Любые root-команды, `systemd`, network namespace, nftables, TUN и сетевые испытания выполнять только внутри VM, созданной специально для этого плана. Запрещено подключать VM к рабочему host network namespace, менять сеть/службы хоста или переносить в VM рабочие профили. В VM использовать только синтетические профили и тестовые ключи. Не помещать секретные значения в argv, shell history, снимки экрана или отчёт.

## Входные условия

Перед запуском VM координатор фиксирует конкретный commit сборки и подтверждает, что внесены исправления, перечисленные в [ревью](../reviews/iteration-03.md):

- публикация сокета с нужным порядком `chmod`/`chown`;
- root daemon сохраняет общий host mount namespace lifetime;
- автоматический connect условен по generation/login lifecycle и не отменяет `manual_stop`;
- logind eligibility исключает `closing` и служебные сессии, ошибка чтения fail-closed;
- frame имеет абсолютный монотонный deadline и ограничение concurrency; ожидание launch не блокирует serial controller;
- nft/sysctl не используют `ip netns exec` с автоматическим `/etc/netns` bind-mount;
- launch разрешает текущие UID/GID/groups на каждый запуск;
- `sing-box check` выполняется с engine identity и ограничениями;
- install/cleanup не присваивают чужую engine identity и не переиспользуют marker другого owner.

Если один из пунктов не подтверждён на ревью кода/сборки, VM-прогон этой ветки не считается приёмочным: зафиксировать блокер и не трактовать ожидаемое поведение как доказанное.

## Разделение сухой проверки и VM evidence

### A. Сухая проверка без системных изменений

Этап не запускает daemon, systemd unit, root-команды, namespace, firewall или сеть. Выполнять в checkout зафиксированного commit; сохранить stdout/stderr и exit status без секретов.

1. Сборка и имеющийся offline/fake-набор проекта без скачивания зависимостей: `cargo test --locked --offline`.
2. Статические проверки Rust: `cargo clippy --locked --all-targets -- -D warnings` (если этот target поддержан текущим toolchain проекта).
3. Проверка unit-файлов без запуска служб: `systemd-analyze verify --man=no packaging/systemd/snow-clientd.service packaging/systemd/snow-client-engine@.service` и отдельно сгенерированный session unit после подстановки синтетического owner UID вместо `@OWNER_UID@`.
При отсутствии установленного binary проверять временные копии с ExecStart/ExecStopPost на собранный binary и EnvironmentFile=/dev/null; это проверка синтаксиса, не штатных install paths.
4. Для синтетического профиля проверить отсутствие direct outbound, IPv4-only маршрут, IPv6 disabled и заданные probe/lease параметры через предусмотренные проектом config-check/fake-тесты. Реальную конфигурацию, полученную из рабочего каталога, не копировать.
5. По результатам ревью проверить исходники на условия из «Входных условий» и отметить ссылки на commit/дифф. Статическая проверка подтверждает только код/конфигурацию; она не подтверждает capabilities фактического unit, logind гонки, kernel datapath или egress.

Если конкретная команда отсутствует в принятой сборке, записать точную причину и фактически использованный эквивалент; не подменять её успешным результатом другого этапа.

### B. Одноразовая VM

1. Создать новую Arch Linux VM со снимком до испытаний; записать версию образа, kernel, systemd, nftables, iproute2, Rust build commit и `sing-box version`. У VM нет общих папок с рабочими профилями и нет доступа к host IPC. Сетевой интерфейс — изолированный VM NAT к специально подготовленной тестовой инфраструктуре; ingress с host/LAN запрещён. Проверить схему изоляции до установки.
2. Подготовить тестовую инфраструктуру: доступ к фиксированному probe `https://www.gstatic.com/generate_204` через тестовый proxy; дополнительно контролируемый HTTPS endpoint для независимого наблюдения; proxy endpoint и тестовый IPv4 TCP/UDP сервис, доступные только в рамках стенда; DNS-зону с известными A/AAAA ответами. Записать адреса/порты стенда как синтетические значения в отдельном закрытом журнале VM, не в общий отчёт. Если инфраструктуры для UDP или HTTPS 204 нет, соответствующую строку матрицы отметить «не выполнено», не выводить результат из TCP.
3. Установить сборку по штатной процедуре D02 только в VM. Создать выделенного тестового owner и отдельный engine account. Использовать синтетический профиль; не устанавливать его в рабочий каталог пользователя. Перед каждым кейсом фиксировать начальные `systemctl`, namespace, nft и маршрутные состояния внутри VM.
4. Выполнять матрицу ниже по одной строке на чистом snapshot или после документированного восстановления исходного состояния. Для crash-кейсов сохранять приложения, которые намеренно переживают daemon, и проверять их изоляцию до cleanup.
5. После серии остановить VM, экспортировать только очищенные журналы и удалить VM/диски/снимки с тестовыми секретами согласно процедуре стенда. Никаких артефактов профиля/ключей в репозиторий.

## Матрица VM

Для каждого кейса записывать: build commit; шаги и UTC timestamps; результат; фактическую длительность до deny/cleanup; daemon/engine unit result; app namespace и маршрут; подтверждение из независимого тестового endpoint; журнал без секретов. Время измерять монотонными отметками тестового harness и отдельно wall clock журналов.

| ID | Сценарий и воспроизводимые действия | Ожидаемый результат / свидетельство |
|---|---|---|
| VM-01 Connect + HTTPS 204 | С чистого состояния вручную подключить синтетический профиль; выполнить разрешённый probe из app namespace к фиксированному gstatic HTTPS endpoint; проверить отдельно наблюдаемый endpoint стенда. | Grant происходит только после 204 и актуального login/stop-предиката; профиль закреплён до сетевых изменений; зафиксированы время запроса, ответ и время перехода состояния. Любой иной код/timeout не выдаёт lease. |
| VM-02 TCP и UDP egress | Через подключённый app namespace выполнить отдельные IPv4 TCP и UDP запросы к контролируемым сервисам. Сопоставить клиентские ответы с логами сервиса/proxy. Затем отключить профиль и повторить. | Оба протокола при активной сессии достигают тестовых сервисов через proxy; после stop новых пакетов нет. Записать счётчики/pcap на тестовой стороне и результаты клиента; TCP не служит заменой UDP. |
| VM-03 DNS в app namespace | Вызвать resolver для тестовых A и AAAA имён из app namespace; проверить ответ и путь запросов. Изменить тестовый DNS-ответ и повторить без замены inode resolver-файла. | A-запрос проходит через tunnel к разрешённому resolver; resolver-файл обновлён на прежнем inode; IPv6 приложение остаётся заблокированным, даже если AAAA получен. Зафиксировать `stat` inode до/после и наблюдение DNS на стенде. |
| VM-04 IPv6 leak | При active connect запросить IPv6 TCP/UDP к контролируемому dual-stack endpoint из app namespace; проверить счётчик на endpoint и попытку клиента. | App IPv6 отключён/egress заблокирован; endpoint не видит пакет. Не считать только отсутствие ответа доказательством: сверить endpoint capture/counters и namespace policy. |
| VM-05 Disconnect и lease | На активном соединении вызвать явный Disconnect; затем отдельно прекратить обновление lease при живом UI/daemon harness. Измерить момент отзыва допуска и последний принятый пакет. | Disconnect сначала отзывает nft-допуск; kernel lease истекает без участия UI/daemon за заданные 12 s от последнего grant/refresh с допуском на планировочную точность. После deny новых пакетов нет. Зафиксировать фактическое время отдельно для обоих механизмов. |
| VM-06 logout и linger | Войти owner, подключиться, запустить тестовый поток; завершить последнюю eligible logind-сессию при linger off, затем повторить с linger on. Проверить также сессию `closing`/служебного класса при наличии безопасного harness для logind. | Ни linger, ни `closing`/служебные сессии не поддерживают lease; поток прекращается после закрытия допуска/истечения lease. Ошибка чтения класса/состояния сессии запрещает grant. Записать время logout, состояния logind, refresh и последнего принятого пакета. |
| VM-07 два login и autoconnect generation | Одновременно открыть две eligible owner-сессии; проверить watcher после входа/выхода одной и последней. Отдельно воспроизвести Status → manual Disconnect → запоздалый автоматический Connect в одном login lifecycle, затем новый login lifecycle. | Одна оставшаяся eligible-сессия не вызывает преждевременный stop; последняя закрывает доступ. Условный autoconnect не снимает `manual_stop` запоздалым сообщением в том же lifecycle; следующий разрешённый lifecycle и ручной connect следуют контракту. Записать session IDs/classes/states, generation и временной порядок событий. |
| VM-08 daemon crash/restart | Подключить профиль и запустить фоновый тестовый процесс в app namespace; аварийно завершить daemon, не убивая приложение. Проверить доступ во время отказа, затем дождаться systemd restart и восстановить управление. | Lease самостоятельно закрывает egress; приложение остаётся в закрытом namespace; pins/state не теряются и новый запуск не допускает прямого выхода. Зафиксировать время crash, restart, expiry и факт сохранения/cleanup namespace/marker. |
| VM-09 engine crash/restart | При живом daemon завершить engine unit во время непрерывных TCP и UDP проб; дождаться health detection и штатного восстановления. | Допуск отзывается, пока engine не подтверждён; нет прямого egress; после восстановления требуется реальный health/probe перед grant. Записать detect/deny/recovery latency и счётчики endpoint. |
| VM-10 switch и rollback | Подключить профиль A; сменить на синтетический B с намеренно неуспешным probe/ошибкой запуска. Повторить вариант, где новый engine стартовал, но последующий health check отказал. | Предыдущий engine полностью остановлен перед новой ревизией; неуспешный switch не открывает egress, выполняется попытка восстановления A; grant появляется только после успешной проверки. Зафиксировать revision, stop/start, probe, rollback и интервал недоступности. |
| VM-11 namespace/TUN collision | До Snow Client создать в VM чужой namespace с именем из синтетического namespace intent/marker (имя случайное и доступно через status) и, отдельным прогоном, host TUN с совпавшим именем. Запустить Connect; после отказа осмотреть эти ресурсы и marker. | Connect завершается безопасной ошибкой; чужой namespace/TUN не переименован, не удалён и не перемещён. Дополнительно проверить остановку в точках после namespace create, marker write и TUN move: повторный start/cleanup не присваивает ресурс без совпавшего root-private marker. Сохранить идентичность ресурсов до/после (inode/ifindex и owner metadata). |
| VM-12 resolver mount collision | До запуска подготовить конфликтующий `/etc/netns/<имя>` и symlink/файл в VM, затем Connect и выполнить разрешённые nft/sysctl/probe/launch операции. | Привилегированные nft/sysctl операции не получают неожиданные bind-mount эффекты от `ip netns exec`; отвергнутый конфликт не изменяет host `/etc` и не читается как доверенная конфигурация. Фиксировать только синтетические пути и метаданные. |
| VM-13 owner UID и groups | Убедиться, что IPC принимает только назначенный UID и сокет имеет ожидаемые владельца/режим; запросить IPC другим UID. Затем выполнить launch, удалить одну supplementary group у owner, создать новую logind-сессию без перезапуска daemon и повторить. | Другой UID отклонён до обработки кадра; Unix socket — владелец owner UID, режим 0600 в root-owned runtime dir. Launch использует текущие UID/GID/groups; удалённая группа отсутствует, новая актуальная идентичность применена; ошибка NSS/user lookup запрещает launch. Сохранить `stat`/credentials и идентификаторы тестовых процессов. |
| VM-14 launch FD и capabilities | Detached launch тестового безвредного helper, который сообщает собственные PID, namespace/mount IDs, UID/GID/groups, capability sets, `NoNewPrivileges`, открытые FD и stdin/out/err destinations. Проверить рабочий каталог и allowlisted environment отдельными случаями. | Child в app netns и отдельном mount namespace; DNS bind виден без изменения исходного host path; stdio направлен в `/dev/null`; лишние FD не унаследованы; UID/GID/groups сброшены, capabilities пусты, NNP включён до пользовательского cwd/exec. Root launch отклоняется. Проверить, что `LD_*` не передаются. Снять `/proc/<pid>/status`, `fd`, `ns/*` и вывод helper без секретов. |
| VM-15 engine identity/capabilities | Во время run и config check зафиксировать systemd properties и `/proc/<pid>/status` процесса sing-box; проверить credential path в runtime без чтения/публикации credential содержимого. | Engine работает под отдельным engine UID, с bounding/ambient capability только `CAP_NET_ADMIN`, `NoNewPrivileges=yes`; root daemon не запускает parser/check для пользовательского профиля с собственными capabilities. Credential выдаётся через systemd `LoadCredential`, plaintext не попадает в argv/journal/отчёт. |
| VM-16 NSS `resolve` на хосте | Включить штатную для выбранного Arch VM конфигурацию NSS с `resolve`; выполнить одинаковый `getaddrinfo`/`getent ahosts` для тестового имени из host owner процесса и из app namespace. Сопоставить с наблюдениями DNS на endpoint/resolver. | Зафиксировать, идёт ли host lookup через Unix socket `systemd-resolved` и отличается ли от per-netns DNS. Host NSS результат не объявлять защищённым одним bind-mount `resolv.conf`; это отдельное ограничение Q7. |
| VM-17 install/restart/cleanup | На чистом состоянии выполнить штатную VM install для owner; проверить, что install не включает службы автоматически. Запустить/остановить/перезапустить daemon, затем повторить штатное завершение и аварийный `ExecStopPost`. Отдельно проверить reinstall для того же owner и отказ при попытке сменить UID с сохранённым state. | Первичная установка не подключает VPN и не включает службы; повторный запуск для того же owner сохраняет корректную принадлежность ресурсов. Смена owner при старом marker/socket отклоняется с диагностикой либо требует отдельной миграции; не усыновляет engine account по одному имени. Проверить unit enable/active, owner config metadata, marker и IPC socket после каждого шага. |
| VM-18 slow frame / delayed launch | Через тестовый Unix client послать неполный кадр с паузами и ограниченно занять IPC slots; отдельно дать launch executor задержанный helper/FUSE-путь, доступный только в VM. Во время этого выполнить Disconnect/health tick. | Абсолютный deadline завершает запрос в заданном лимите; ограничение соединений не позволяет исчерпать ресурсы; serial controller продолжает stop/tick. Client timeout сам по себе не считается доказательством серверной отмены. Записать длительности чтения кадра, очередь, stop и tick. |

## Сводка доказательств и критерии завершения

Результат VM-прогона должен содержать ссылку на commit/образ VM, заполненную матрицу со статусом `pass`, `fail`, `blocked` или `not run`, очищенные журналы и значения измерений. Минимум для сетевых сценариев: timestamp Connect/grant/revoke, длительность probe, lease expiry, последний успешно принятый TCP/UDP пакет, DNS-путь, IPv6 endpoint observation, остановки/восстановления daemon и engine, rollback interval. Для identity-сценариев: socket mode/owner, peer UID, UID/GID/groups, capability sets, NNP, открытые FD, namespace IDs, NSS module/resolution path.

Успешные fake-тесты и `sing-box check` не заменяют VM evidence. Непроверенный сценарий остаётся `not run`; отсутствие endpoint-пакетов без наблюдения endpoint не доказывает блокировку. При любом неожиданном host-side изменении тест немедленно прекращается, а VM и её сетевой интерфейс изолируются; исправлять host state этим планом нельзя.

## Источники требований

- [Рабочий контракт D02](../../CONTRACTS.md#d02-демон-подключение-и-граница-привилегий)
- [Независимое ревью D02, включая обязательные исправления и VM verdict](../reviews/iteration-03.md)
- [systemd daemon unit](../../../packaging/systemd/snow-clientd.service)
- [systemd engine unit](../../../packaging/systemd/snow-client-engine@.service)
- [systemd session watcher unit](../../../packaging/systemd/snow-client-session.service.in)
