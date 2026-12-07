# ADR-005: системный сетевой демон и full-tunnel D02

Статус: **Proposed** в деталях IPC/топологии. Направление «добавить демона и подключение» явно разрешено владельцем. Документ фиксирует рабочую реализацию D02, не объявляет её измеренно безопасной.

## Контекст

D01 хранит профили без сети. Подключение должно переживать TUI, закрывать трафик при отказах и не давать UI произвольные привилегированные команды. Нужны autoconnect/login и возврат к прежнему серверу при ошибке switch.

## Альтернативы

User daemon с широким sudo; root монолит с пользовательскими файлами; непривилегированные clients и ограниченный system daemon с typed IPC. Для TUN: создавать в app netns через sing-box netns option либо создавать неадресованный gVisor TUN и переносить из host netns.

## Рабочее решение и аргументация

Выбраны ограниченный root controller, Unix SO_PEERCRED, отдельный systemd engine UID/LoadCredential, private namespace и nft timeout lease. Engine создаёт TUN address=[]; адрес назначает helper после переноса. Так engine не получает CAP_SYS_ADMIN и не создаёт явный IPv4 connected route в host netns. Точные команды/пути/unit имена фиксированы, пользователь передаёт только профиль/argv приложения после сброса прав.

## Последствия

Одно активное подключение, полный IPv4-туннель, IPv6 blocked, нет direct fallback. Split — отдельная вертикаль. Сохраняются закрытый netns для живых приложений, pin активного snapshot, отсоединённый launch с GUI/D-Bus. Для работы требуется явная административная установка; agent не меняет рабочую сеть при разработке.

## Риски

Root helper требует SYS_ADMIN для netns/mount, UID/GID switching и CHOWN сокета; его код нуждается в критическом review. Systemd, nft, gVisor empty address, caps/drop, DNS bind mounts, logout timing и packet leakage требуют VM-тестов. Config check/fake Backend не доказывают live datapath. Polling login/health имеет задержки, credentials не zeroize. Интерактивный stdio launch и перенос split пока не входят в D02.

## Уточнение после независимого ревью D02

Root controller работает в host mount namespace, чтобы именованные netns handles были доступны следующему ExecStart/ExecStopPost. Engine сохраняет собственный filesystem sandbox. Namespace получает случайное имя, durable intent записывается до создания; pending recovery ограничен собственным намерением и проверенным network nsfs/lo, завершённый marker закрепляет UID/dev/ino.

AutoConnect условен по generation/manual_stop; login epoch включает boot/session/timestamp и исключает closing/служебные сессии. IPC path фиксирован, абсолютный frame deadline2s и отдельный send deadline2s. Detached launch использует один bounded worker и текущие локальные группы; probe/launch монтируют только проверенный DNS FD, nft/sysctl не используют ip netns exec. Engine check выполняется в ExecStartPre под engine UID.

[Ревью и обработка](../reviews/iteration-03-response.md), [план VM](../testing/daemon-vm.md). Исправления не переводят ADR в Accepted и не доказывают работоспособность Linux datapath.

## D03: результат VM без смены статуса

[Реальная VM-проверка](../testing/daemon-vm-results.md) подтвердила базовый VLESS/Hy2 datapath и выявила необходимость исправления DNS bind: open_tree по source FD до unshare, move_mount в private child, Linux≥5.2. Все внутренние ip -n заменены setns-only перед обычным ip, чтобы не выполнять bind_etc. Полномочия не расширены. Engine NET_ADMIN и app UID/NNP/действующие caps/FD проверены; bounding mask app сохраняется. Частичные VM-результаты не равны согласию владельца или полной матрице leak/crash/GUI испытаний; статус остаётся Proposed.
