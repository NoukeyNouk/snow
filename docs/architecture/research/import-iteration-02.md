# Входной контракт импорта: первая Rust-вертикаль

Дата проверки источников: 2026-12-06. Область — одиночный офлайн-импорт `hysteria2`/`hy2` и `vless` URI для начального профиля Hy2 TLS+SNI+Salamander, VLESS TCP+TLS/REALITY+Vision и WS+TLS. Это проверка границы импорта, не спецификация приложения и не подтверждение совместимости конкретной сборки.

## Короткий вывод

Контракт в целом реализуем: разобрать URI, строго проверить поля и их сочетания, построить типизированную запись, а затем передать адаптеру сборки можно без запуска сети. Требуются два уточнения:

1. **Hy2 `userpass`:** URI credentials целиком являются auth; для режима `userpass` формат — `username:password`. После percent-decoding значение следует сохранить как одну auth-строку, не трактовать `:` как разделитель URI userinfo и не терять его при генерации sing-box password: документация sing-box явно говорит, что он не имеет отдельного alias `userpass`, и ожидает объединённую строку как password.
2. **VLESS REALITY URI aliases:** официальные sing-box docs описывают поля конфигурации, а Xray share-link proposal описывает более старые параметры VLESS, но не REALITY. Поэтому нет подтверждённого официального универсального URI-набора для `pbk`/`publicKey` и `sid`/`shortId`. Зафиксировать небольшой whitelist алиасов как продуктовый контракт либо принимать только документированные выбранные ключи; все прочие — явный отказ. Не объявлять оба написания равноценными стандартными без отдельного решения.

## Матрица решения

| Вход / случай | Решение | Основание и крайний случай |
|---|---|---|
| `hysteria2://` или `hy2://` | **Принять** | Оба написания указаны в URI scheme Hysteria 2. |
| Hy2 без auth, пустой auth, некорректный host | **Отклонить** | Контракт требует auth и адрес для профиля; URI docs задают опциональную форму auth синтаксически, но sing-box outbound требует password/server/port. Это намеренно более строгая продуктовая проверка. |
| Hy2 auth со спецсимволами | **Принять**, если escape корректен; декодировать ровно один раз | Официальная схема требует percent-encoding auth как userinfo. Повреждённые `%`-escape, неверный UTF-8 там, где ожидается текст, и двусмысленное повторное декодирование — отказ. Не выводить исходную URI в ошибку. |
| Hy2 userpass `username:password` | **Принять** как полное значение auth/password; `:` может быть закодирован `%3A` | Схема документирует этот формат; sing-box не имеет отдельного userpass alias, а ожидает объединённое значение как `password`. Пустой компонент или неоднозначное необработанное `@` — отказ; percent-encoded разделитель должен сохранить буквальный смысл. |
| Hy2 без порта | **Принять**, назначить 443 | Это default официальной URI scheme. Порт `0`, >65535, пустой после двоеточия или нечисловой — отказ. |
| IPv6 host в квадратных скобках | **Принять** после проверки URI parser; без скобок с портом — отказ | Общая URI-структура и VLESS share-link proposal требуют скобки для IPv6. Не делить authority по первому/последнему `:` вручную. |
| Hy2 `sni`, `obfs=salamander`, `obfs-password` | **Принять** | Имена так указаны в Hysteria URI docs. Для начального набора требуется TLS (включая SNI, если передан) и Salamander с непустым паролем; неизвестный `obfs` — отказ. Отсутствие SNI допустимо только если владелец выберет default-to-server-host; иначе следует потребовать явный SNI — это продуктовое решение, не URI требование. |
| Hy2 `insecure=1` или `insecure=true` | **Отклонить** | URI docs определяют только `1`/`0`; задача запрещает insecure. Явное `0` можно принять, `true`, `yes`, пустое/повторное значение — отказ. |
| Hy2 неизвестный или повторённый query parameter | **Отклонить** | Hysteria docs допускают расширение третьими реализациями, но не обещают взаимопонимание. `stun` repeatability относится к Realm scheme; для обычного Hy2 профиля неизвестное/дублированное поле не отбрасывать молча. |
| Hy2 `#fragment` | **Принять** как отображаемое имя | Официальная схема говорит, что fragment — human-readable name, не параметр подключения. Percent-decode один раз и ограничить длину/контрольные символы. |
| `vless://uuid@host:port?...` с валидным UUID и заданным портом | **Принять** после строгого разбора | Xray share-link proposal задаёт обязательные UUID, host, port 1–65535; IPv6 требует `[ ]`. В отличие от Hy2, default port в предложении отсутствует — не подставлять. |
| VLESS query spellings `type`, `security`, `flow`, `sni`, `host`, `path` | **Принимать только по явной whitelist** | Xray proposal задаёт эти ключи и регистрочувствительность; предложение не равно гарантиям любого генератора ссылок. Для текущего scope `type=tcp`/отсутствие как tcp; `type=ws`; `security=tls` или `reality`; flow только `xtls-rprx-vision` для согласованных Vision-сочетаний. Любые другие enum — отказ. |
| VLESS aliases (`network`/`transport`, `tls`/`security`, alternate capitalization) | **Отклонить**, пока не внесены отдельным контрактом | У VLESS share-link предложение запрещает повторы и говорит, что имена параметров и значения case-sensitive. Авто-нормализация создаёт неоднозначность, например два aliases одного поля с разными значениями. |
| VLESS REALITY public key / short ID | **Требовать оба; проверить формат**, но имя URI-ключей закрепить явно | sing-box использует `tls.reality.public_key` и `short_id`; актуальная Xray документация именует клиентский public-key `password` (старое имя `publicKey`) и `shortId`. Это имена конфигурации движков, не доказательство URI alias. Предлагаю после решения владельца принять по одному каноническому URI ключу для каждого поля, а legacy варианты либо явно перечислить, либо отвергать. Public key — секрет конфигурации клиента, редактировать в диагностике. |
| REALITY + WS | **Отклонить** | Xray REALITY docs ограничивают REALITY транспортами RAW, XHTTP, gRPC; WS не входит. Начальная поддержка WS должна быть TLS. |
| VLESS TCP + TLS + Vision | **Принять при проверке** | sing-box документирует flow `xtls-rprx-vision`; Xray docs требуют внешний security слой для VLESS, кроме private/trusted случаев. На импорте задать однозначную матрицу: Vision только TCP/RAW + TLS/REALITY согласно возможностям зафиксированной версии; Vision с WS — отказ. Наличие поля в справочнике само по себе не доказывает совместимость конкретной сборки. |
| VLESS WS + TLS, path/host | **Принять** при `type=ws`, `security=tls`; путь/host декодировать | sing-box описывает WebSocket transport; path и headers должны совпадать с сервером. Пустой/повторный ключ, неизвестные параметры, TLS `allowInsecure`/`insecure=true` — отказ. Не применять URL decoding дважды к `%2F` или `%25`. |
| Любой VLESS без `security` / `security=none` | **Отклонить** | Начальный набор требует TLS или REALITY; Xray share-link proposal по умолчанию допускает `none`, поэтому импортёр должен намеренно сузить стандарт. |
| Query дубли, включая одно имя после percent-decoding или параллельные aliases | **Отклонить до нормализации** | Proposal требует, чтобы один параметр не повторялся; надо также запретить разные имена, отображающиеся в одно внутреннее поле. Не выбирать «первое» или «последнее» значение. |
| VLESS fragment / display label | **Принять** как имя профиля | Не часть транспортного контракта; после percent-decoding удалить/отклонить управляющие символы. Не включать в соединительную конфигурацию. |

## Percent-encoding и безопасная обработка

- Сначала разобрать общую URI-структуру корректным parser-ом, затем проверить raw query на повторные ключи и только затем декодировать компоненты по правилам выбранной схемы. Не применять form decoding: `+` в URI не следует автоматически превращать в пробел.
- Hysteria URI требует percent-encoding userinfo спецсимволов. VLESS proposal говорит, что значения URL-полей percent-encoded через `encodeURIComponent`; также отдельно задаёт регистрочувствительность ключей/значений. Хост и порт — структурные компоненты, не query text.
- Не поддерживать несколько `@`, незакрытые IPv6 brackets, пустой/несколько портов в VLESS, malformed `%xx`, повторное декодирование, NUL/control characters. Нормализация IDN/IPv6 должна быть детерминированной; URI contract для VLESS требует IDN в punycode.
- Ошибки должны называть поле и тип причины, но не исходный URI, auth, UUID, SNI, ключ REALITY, путь с чувствительными значениями или сырые query-pairs. Вызов движка не передавать с секретами через argv; конфиг и диагностические строки также редактировать.

## Факты, ограничения и предложения

**Документированные факты.** Hysteria 2 URI допускает `hysteria2` и `hy2`, default port 443, userpass `username:password`, Salamander/Gecko, SNI и `insecure` со значениями `1`/`0`; fragment — только display name. sing-box Hysteria2 требует TLS, а для userpass получает комбинированную строку как password. sing-box VLESS требует server, port, UUID; его текущая документация перечисляет Vision как flow. TLS `insecure` принимает любой сертификат. REALITY client поля sing-box: `public_key`, `short_id`; Xray docs: `password` (ранее `publicKey`), `shortId`, плюс требования к even-length hex short ID до 16 символов с возможной пустой строкой. Xray docs говорят, что REALITY подходит RAW/XHTTP/gRPC, не WS. V2Ray WS transport у sing-box имеет `path` и headers.

**Ограничения источников.** VLESS share-link текст — закрытое GitHub issue с предложением стандарта от 2020 года, а не описание URI в sing-box docs; в нём нет современных REALITY ключей. Нельзя вывести универсальную каноничность `pbk`, `sid`, `publicKey`, `shortId` или `password` из конфиг-документации. Официальные docs меняются; параметры конкретной установленной версии и собранных build tags требуют отдельной проверки позднее.

**Предлагаемая граница первой итерации.** Поддержать только перечисленные в задаче транспорт/security-комбинации, точные spelling aliases зафиксировать в парсере, reject unknown/duplicate/insecure, сохранить Hy2 userpass целиком, не подставлять VLESS port. Для Hy2 решить явный SNI vs server-host fallback. Для REALITY согласовать whitelist URI-ключей до реализации; parser должен выдавать типизированную пару `public_key`/`short_id`, не распространять названия конкретного движка.

**Проверяемость.** Синтаксические и семантические правила URI проверяемы офлайн на таблице обезличенных случаев: valid/invalid escapes, auth с `%3A`/`%40`, bracketed IPv6, default/invalid ports, повторные ключи и комбинации transport/security/flow. Формат REALITY key и UUID можно валидировать локально. Поддержку сочетания движком можно подтвердить только с закреплённой версией сборки; статический аудит справки не доказывает сетевое подключение. В рамках задачи парсер, движок, тесты и сеть не запускались.

## Первичные источники

- [Hysteria 2 URI Scheme](https://github.com/HyNetworks/hysteria-website/blob/master/docs/docs/developers/URI-Scheme.md)
- [sing-box Hysteria2 outbound](https://sing-box.sagernet.org/configuration/outbound/hysteria2/)
- [sing-box VLESS outbound](https://sing-box.sagernet.org/configuration/outbound/vless/)
- [sing-box TLS](https://sing-box.sagernet.org/configuration/shared/tls/)
- [sing-box V2Ray Transport](https://sing-box.sagernet.org/configuration/shared/v2ray-transport/)
- [Project X VLESS Sharing Link Standard Proposal](https://github.com/XTLS/Xray-core/issues/91)
- [Xray REALITY](https://xtls.github.io/en/config/transports/reality.html)
- [Xray VLESS outbound](https://xtls.github.io/en/config/outbounds/vless.html)
