# D02: минимальный sing-box fixture для disposable Arch VM

Статус: рабочая заметка для VM-прогона; это план, не результат испытания и не новый контракт.

## Что покрывает fixture

Нужен loopback VLESS/TLS server, чтобы проверить созданный приложением профиль через настоящий `sing-box check`, launch systemd unit и `LinuxBackend::probe()`. Клиент ходит на `127.0.0.1:18443`, но проверяет TLS имя `vless-fixture.test`; CA заранее добавлен в trust store самой VM. `insecure` не задаётся. UUID ниже синтетический и предназначен только для стенда.

Приложение пробует только `https://www.gstatic.com/generate_204` и принимает результат, если curl завершился успешно и тело `204` (код ответа) совпал. Поэтому для полного D02 connect/probe серверному sing-box нужен обычный исходящий доступ к gstatic через сетевой интерфейс VM. Loopback fixture проверяет proxy hop, но сам по себе не заменяет внешний endpoint проверки. Исходящий доступ должен быть ограничен и настроен только на disposable VM; host network, host routes, host firewall и действующие VPN не трогать.

## Server и тестовый сертификат

Все команды этого раздела выполняются **внутри disposable Arch VM**. Потребуются `openssl`, `sing-box`, `ca-certificates-utils`; эта заметка ничего не устанавливает и не запускает. Пути и UUID — синтетические.

```sh
sudo install -d -o "$(id -un)" -g "$(id -gn)" -m 0700 /var/lib/snow-fixture
cd /var/lib/snow-fixture

openssl req -x509 -newkey rsa:3072 -nodes -days 30 \
  -keyout fixture-ca.key -out fixture-ca.pem \
  -subj '/CN=Snow D02 VM fixture CA' \
  -addext 'basicConstraints=critical,CA:TRUE' \
  -addext 'keyUsage=critical,keyCertSign,cRLSign'

openssl req -new -newkey rsa:2048 -nodes \
  -keyout server-key.pem -out server.csr \
  -subj '/CN=vless-fixture.test'
cat > server.ext <<'EOF'
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=DNS:vless-fixture.test
EOF
openssl x509 -req -days 30 -in server.csr \
  -CA fixture-ca.pem -CAkey fixture-ca.key -CAcreateserial \
  -extfile server.ext -out server.pem

sudo install -m 0644 fixture-ca.pem \
  /etc/ca-certificates/trust-source/anchors/snow-d02-fixture-ca.pem
sudo update-ca-trust
```

Не копировать CA private key или server private key из VM в репозиторий. В D02 client config TLS использует system trust; URI только задаёт SNI/ожидаемое имя. Такой порядок проверяет цепочку, имя сертификата и обычный trust path без исключения проверки.

Пример server config `/var/lib/snow-fixture/server.json` для актуальной sing-box schema:

```json
{
  "log": { "level": "info" },
  "inbounds": [
    {
      "type": "vless",
      "tag": "fixture-vless",
      "listen": "127.0.0.1",
      "listen_port": 18443,
      "users": [
        {
          "name": "d02-synthetic",
          "uuid": "11111111-2222-4333-8444-555555555555"
        }
      ],
      "tls": {
        "enabled": true,
        "certificate_path": "/var/lib/snow-fixture/server.pem",
        "key_path": "/var/lib/snow-fixture/server-key.pem"
      }
    }
  ],
  "outbounds": [ { "type": "direct", "tag": "direct" } ],
  "route": { "final": "direct" }
}
```

VLESS inbound listen address обязан оставаться `127.0.0.1`, без VM/host bridge bind. Запустить foreground в отдельном VM terminal после проверки схемы: `sudo sing-box check -c /var/lib/snow-fixture/server.json`, затем `sudo sing-box run -c /var/lib/snow-fixture/server.json`. Не добавлять port forwarding с host и не открывать этот inbound наружу.

Профиль импортировать из синтетического URI:

```text
vless://11111111-2222-4333-8444-555555555555@127.0.0.1:18443?security=tls&sni=vless-fixture.test&type=tcp#D02-VM-fixture
```

Проверить, что версия установленного движка принимает сгенерированный клиентский JSON штатным `sing-box check` через проектный путь. Профиль не должен содержать `insecure`, flow/Vision, Reality, WebSocket или пользовательский trust override: для этого среза нужен только TCP+TLS, используемый существующим VLESS generator. Клиентский probe создаётся backend сам: curl `--disable --silent --noproxy * --connect-timeout 2 --max-time 4 --output /dev/null --write-out %{http_code}` к фиксированному `gstatic204` URL.

## Eligible logind session и запуск

Использовать пользователя VM, чей UID передан daemon как owner UID. Надёжный базовый сценарий — войти этим пользователем через VM tty/console, где PAM stack включает `pam_systemd`; оставить сессию активной на всё время теста. Проверить фактические поля, потому что PAM и конфигурация конкретного образа определяют регистрацию:

```sh
loginctl list-sessions
loginctl show-session "$XDG_SESSION_ID" \
  -p User -p State -p Class -p Type -p TimestampMonotonic
```

Нужны соответствующие owner UID, `State=active` либо `online`, класс из allowlist реализации (`user`, `user-early`, `user-light`, `user-early-light`) и boot ID + session ID + `TimestampMonotonic`. Проверка фактических sessions в коде — `login_sessions()`/`logged_in()` и `LinuxBackend::owner_present()`; ошибки logind блокируют grant. `lingering` не заменяет login session.

Для повторяемого теста в уже загруженной VM допустим transient service с PAM session через system manager (вызов от root из VM; подставить числовой UID тестового пользователя). Оставить интерактивную оболочку живой и сверить `loginctl` результат, прежде чем Connect:

```sh
sudo systemd-run --wait --collect --pty --uid=1000 \
  --property=Type=exec --property=PAMName=login \
  /usr/bin/bash -l
```

`PAMName=login` открывает PAM session только если соответствующий PAM service на образе включает `pam_systemd`; TTY/PTY влияет на выбранный `Class`. Не считать сам факт успешного `systemd-run` доказательством eligibility: если новый session не появился или его class/state вне allowlist, перейти к обычному VM console login. Не использовать `systemd-run --user` для этого пути: он может не создать независимый login session ожидаемого класса. Закрытие shell завершает тестовую session.

С активной session выполнить штатный Connect с импортированным fixture profile через UI/IPC-путь проекта. Дождаться `Ready`, проверить, что фиксированный probe прошёл, затем сделать Launch тестового пользовательского процесса через daemon. Для TCP проверить HTTP(S) доступ из приложения к тестовому URL, затем выполнить минимум один UDP-запрос из запущенного тем же Launch процесса (например, `dig @9.9.9.9 example.com A +time=3 +tries=1`). Успешный DNS response подтверждает UDP DNS path/ответ; при неудаче отдельно выяснить доступность DNS из VM и формат ответа, не делать вывод о полном UDP покрытии по одному DNS запросу. Root probe UID и приложение owner UID используют разные правила nft; результат надо читать вместе с `probe()` и launch, не только по состоянию systemd unit.

После проверки штатно Disconnect/закрыть daemon-managed session, остановить только fixture server в VM и удалить локальные fixture файлы/trust anchor в disposable VM. VM затем уничтожается целиком. Не переносить команды очистки на host.

## Границы вывода

- Это проверяет реальный D02 connect/launch path только на disposable VM и при реально доступном gstatic. `curl` success и `204` являются необходимым условием `Ready` через этот probe; успешный VLESS TLS handshake сам по себе не достаточен.
- UDP-проверка DNS проверяет один UDP путь. Она не подтверждает произвольные UDP приложения, IPv6, split routing, leak absence при всех отказах или гонки logout/Connect.
- В текущем профиле TLS trust берётся из системного CA store, так как generator включает TLS/SNI, но не позволяет профилю задавать отдельный CA. Поэтому CA anchor надо добавлять только в disposable VM и удалить вместе с ней.
- Серверный `direct` outbound нужен лишь как удалённый конец proxy в fixture и не меняет D02 client, где direct outbound запрещён. Fixture server loopback-bound; NAT/egress VM — отдельная лабораторная предпосылка.
- `PAMName=login` — вариант создания сессии, зависимый от PAM образа. Свидетельство — запись logind с разрешёнными UID/state/class, а не команда запуска. `TimestampMonotonic` используется как часть epoch identity с boot ID и session ID согласно D02.
- Статическая заметка и конфигурационная схема не доказывают поведение установленной Arch VM. Версии sing-box/systemd и фактический PAM/logind следует фиксировать рядом с результатом будущего прогона.

## Основания

- D02 probe: [`src/backend.rs`](../../../src/backend.rs) (`PROBE_URL`); `prepare()`/`probe()` и session admission: [`src/daemon/linux.rs`](../../../src/daemon/linux.rs); профильные синтетические конфиги: [`tests/backend.rs`](../../../tests/backend.rs).
- Рабочая граница D02 и ограничение root/network испытаний: [`CONTRACTS.md`](../../CONTRACTS.md), раздел D02.
- Официальная схема [VLESS inbound](https://sing-box.sagernet.org/configuration/inbound/vless/), [TLS](https://sing-box.sagernet.org/configuration/shared/tls/) и [VLESS outbound](https://sing-box.sagernet.org/configuration/outbound/vless/) sing-box.
- Официальные описания [systemd-run](https://www.freedesktop.org/software/systemd/man/latest/systemd-run.html), [PAMName=](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html#PAMName=) и [pam_systemd session classes](https://www.freedesktop.org/software/systemd/man/latest/pam_systemd.html#Options).
