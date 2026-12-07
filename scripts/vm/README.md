# Стенд D03

Это тестовые инструменты, не часть рабочего клиента. Все привилегированные команды выполняются **в disposable VM**. Скрипты требуют hostname `snow-d02-vm`, root-owned маркер `/etc/snow-vm-fixture` с текстом `disposable Snow Client VM only\n`, локального владельца `snow-test` UID2000 и установленного клиента. Host driver использует только loopback SSH и отдельный ключ. На хосте не запускать guest-скрипты через sudo.

## Подготовка VM

Фактически использованы официальный образ `Arch-Linux-x86_64-cloudimg-20261201.633489.qcow2` и QEMU11.1.4/KVM. Образ и QCOW2 overlay находятся в игнорируемом `target/vm` (0700), shared folders, tap/bridge и SSH agent forwarding отсутствуют. Только SSH проброшен с `127.0.0.1:22185` в порт22 VM. NAT нужен для Arch packages и фиксированного gstatic HTTPS probe.

Образ: [официальный mirror](https://geo.mirror.pkgbuild.com/images/latest/). Проверить SHA256 и `.sig`; CI public key — из [официального arch-boxes README](https://github.com/archlinux/arch-boxes#releases). QEMU пакеты распаковывались локально из официального Arch mirror после GPG-проверки через публичный Arch keyring; системная установка на хосте не выполнялась. Нужны qemu-system-x86/common/firmware/img, seabios, libslirp и недостающие зависимости ldd (в этом прогоне rdma-core, vde2, libxdp, libcbor, ndctl, dtc, libaio). Переменные LD_LIBRARY_PATH/QEMU_MODULE_DIR задаются только процессу QEMU. Если keyring ASCII-armored, сначала `gpg --homedir target/vm/gnupg --dearmor` в отдельный task-local keyring.

NoCloud seed ISO содержит user-data и meta-data с volume label `cidata`; использовался pycdlib1.22.0 в отдельном venv. User-data:

- hostname `snow-d02-vm`, `disable_root: false`, `ssh_pwauth: false`;
- root и snow-test UID2000 получают **новый тестовый** SSH public key, private key остаётся только в target/vm/ssh-key, mode0600;
- root account разблокирован случайным одноразовым hash из `openssl passwd -6 -stdin`, пароль не используется и не публикуется;
- write_files создаёт точный VM marker с mode0600;
- bootcmd: mask `systemd-time-wait-sync.service` (в этом стенде NTP не проходил), enable sshd, start sshd **с --no-block**, чтобы не заблокировать cloud-init ordering.

Образ используется как read-only base для отдельного 16GiB overlay. Пример аргументов локально распакованного QEMU:

```text
-machine q35,accel=kvm -cpu host -m 2048 -smp 2 -nodefaults
-L target/vm/root/usr/share/qemu
-drive file=target/vm/disk.qcow2,if=virtio,format=qcow2
-drive file=target/vm/seed.iso,media=cdrom,readonly=on
-netdev user,id=net0,hostfwd=tcp:127.0.0.1:22185-:22
-device virtio-net-pci,netdev=net0,romfile=
-display none
```

Диски, ISO, ключи и сырые логи в Git не добавлять. Подтвердить host key через собственную консоль/QMP стенда и сохранить его в target/vm/known_hosts; последующие подключения — StrictHostKeyChecking=yes, GlobalKnownHostsFile=/dev/null, UserKnownHostsFile только этого стенда, IdentitiesOnly=yes, ForwardAgent=no, -F /dev/null.

## Прогон

1. Передать `guest-bootstrap.py` в root SSH **VM** и выполнить. Он обновляет guest, создаёт синтетический CA и loopback VLESS TLS/Hysteria2 server, добавляет CA только в guest trust. После обновления kernel **перезагрузить VM**, иначе загруженное ядро может остаться без своих модулей.
2. Собрать `cargo build --locked --release`, передать binary в `/root/snow-client` VM, выполнить там `install --owner-uid 2000` и `systemctl start snow-clientd.service snow-fixture.service`. Установщик службы не включает. На основном хосте эти команды не выполнялись.
3. Скопировать `guest-probe.py` в `/usr/local/bin/snow-vm-probe` VM и запустить там `systemd-run --unit=snow-probe-servers --collect /usr/bin/python /usr/local/bin/snow-vm-probe server`. HTTP/UDP fixtures слушают guest IPv4:18080/18081; наружу они не проброшены.
4. Оставить открытую SSH/PAM login-сессию snow-test. Импортировать URI из [заметки fixtures](../../docs/architecture/testing/vm-fixture-notes.md) через stdin и выбрать его. Для Hysteria2: loopback127.0.0.1:18445, пароль `SYNTHETIC_HY2_VM_PASSWORD`, SNI `vless-fixture.test`. Проверка TLS остаётся включённой.
5. От root **VM** выполнить `guest-security-check.py` на свежем daemon runtime до первого подключения, затем `guest-check.py` отдельно с выбранным VLESS и Hy2. Первый скрипт проверяет namespace mount trap, UID/caps/groups, TUN collision, unsafe resolver, UID migration и NSS. Второй проверяет connect/launch/stop/rollback/restart/lease и сохраняет уникальные probe logs.
6. Host driver `python3 scripts/vm/login-check.py --runtime target/vm --port 22185` сам создаёт owner SSH sessions и проверяет stop, новый login, два login, последний logout с linger и SIGKILL recovery. Использовать только подготовленный fixture VM. Он завершает свои SSH процессы и выключает guest watcher/linger.
7. При активном owner login выполнить в VM `guest-failure-check.py`: медленный IPC-frame и восстановление после смерти engine. Сохранять реальные exit codes; несовпадение — fail, не основание ослаблять expected result.
8. Завершить guest через poweroff, дождаться выхода своего QEMU. Локальные данные оставить только в игнорируемом приватном каталоге либо удалить по процедуре стенда.

[Фактические результаты и границы](../../docs/architecture/testing/daemon-vm-results.md), [полная матрица](../../docs/architecture/testing/daemon-vm.md). Инструменты не заменяют независимый packet capture и испытания всех crash points.
