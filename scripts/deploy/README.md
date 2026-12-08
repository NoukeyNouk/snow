# Базовая замена Mega VPN на Snow Client


Для **уже установленного** Snow используйте `scripts/update-new.sh` от владельца: собирает release, обновляет обе копии binary, при пустом SRS-каталоге компилирует portable `../Mega_vpn/config/split.json`, перезапускает daemon и подключает split. Не читает рабочий JSON или ключи, не выполняет испытания отключений. Старый backup/rollback сохраняется. Полный SRS-комплект переиспользуется, частичный не перезаписывается. `--prepare-only PATH` компилирует без sudo/служб. Подробности — [README](../../README.md).

Запускать из обычного терминала основного пользователя, **без sudo перед install-new.sh**:

```sh
./scripts/install-new.sh
```

Скрипт собирает release от вашего пользователя. Если профиль нового клиента ещё не выбран, предложит скрыто ввести ключ или выберет единственный имеющийся профиль. Затем сам вызовет sudo. По умолчанию заменяется проверенная связка `sing-vpn.service`, `vpn-watchdog.service`, `mega-vpn-rules.timer/service` и `sing-box.service`, namespace `hy2-vpn`. Перед остановкой проверяются их принадлежность и stop-команды. Общий пакет sing-box не переустанавливается; нужна проверенная версия1.14.8 с gVisor/QUIC/uTLS и системные ip/nft/curl/loginctl/sysctl/useradd.

Старые службы маскируются, но не удаляются. Их конфигурация, скрипты, состояния и unit-файлы сохраняются в закрытом `/var/lib/snow-client-migration/backups/ID` (0700, manifest/log0600). Скрипт устанавливает новый Rust binary и службы, подключает выбранный профиль, проверяет Ready и включает автозапуск. `run-vpn PROGRAM ARGS` переключается на `snow-client launch -- PROGRAM ARGS`. Это detached запуск, stdout/stdin/stderr приложения — /dev/null.

Если установка или проверка нового соединения не проходит, выполняется автоматический откат. При ручном откате:

```sh
./scripts/restore-old.sh
```

Если checkout проекта недоступен, работает сохранённая вне него команда:

```sh
sudo /usr/local/sbin/snow-client-restore-old
```

Она останавливает и маскирует новый daemon/engine/watcher, проверяет остановку, восстанавливает старые файлы и прежний набор активных служб, затем запускает старую VPN-проверку. Старые enable-ссылки не меняются при переключении. Имена namespaces не удаляются, процессы приложений не завершаются. При восстановлении изменённый старый resolver записывается в прежний inode. Если probe старого VPN не проходит, команда возвращает ошибку; повторный запуск снова проверяет связь.

Новый клиент после отката остаётся установленным, но его службы замаскированы; профили пользователя сохраняются. Для повторной замены снова запустите install-new.sh. Текущий этап пишется в manifest до изменений; после прерывания питания используйте ручной rollback. При невозможности самого отката (например, отказ файловой системы или неостановленный привилегированный процесс) ошибка не скрывается: сохраните backup и смотрите закрытый operations.log. Не публикуйте его или копии конфигураций.

Варианты:

```sh
./scripts/install-new.sh --binary "$PWD/target/release/snow-client"
./scripts/install-new.sh --legacy-netns CUSTOM_NAME
./scripts/install-new.sh --replace-engine sing-box.service
./scripts/restore-old.sh --backup ID
```

Параметр `--replace-engine` подтверждает, какой старый движок заменять; для имеющейся установки значение по умолчанию — sing-box.service. Дополнительные зависимые службы, сторонняя Snow установка, неизвестный teardown/StopPost, runtime enable, mount points и symlink legacy resolver получают отказ до соответствующего опасного действия. Скрипты предназначены для исследованного Mega VPN, не для произвольного Amnezia/другого VPN.

При наличии всех шести `/var/lib/mega-vpn-rules/{block,proxy,direct}-{domain,ip}.srs` установщик включает split для выбранного профиля до connect. DNS и приоритет правил перенесены из legacy; SRS используются на прежнем месте без чтения ключей. Новый updater пока отсутствует, старый timer остаётся замаскированным. Без этих файлов сохраняется выбранный режим профиля (по умолчанию full). Управление: `snow-client split on|off|status`, затем `snow-client connect`; TUI — пункт 10, затем 7. Старые приложения могут остаться в старом закрытом namespace — запускайте нужные приложения заново через run-vpn. Проверка backup/rollback использует симуляцию; эти скрипты на рабочем хосте не запускались.

Проверки без root/изменения служб:

```sh
python3 tests/test_migration.py
sh -n scripts/install-new.sh scripts/restore-old.sh
./scripts/install-new.sh --help
./scripts/restore-old.sh --help
```
