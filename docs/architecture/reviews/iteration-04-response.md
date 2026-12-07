# Обработка ревью D03

Координатор, 2026-12-07. [Независимый Sol/high отчёт](iteration-04.md) проверял ограниченный diff и VM harness; полное D02 ревью не повторялось. Просмотр ip -n расширен после нового конкретного runtime finding. [Итоговые VM-результаты](../testing/daemon-vm-results.md) получены координатором после замечаний. Старые строки «ожидается» в отчёте описывают момент ревью.

- DNS bind: open_tree по проверенному FD до unshare, move_mount в private child namespace; проверен production connect и dev/inode в production launch. Нужен Linux≥5.2, лишних capabilities не добавлено.
- P1 ip -n: удалён из production, обычные IP-команды запускаются после setns; pending interfaces query использует тот же валидированный FD без рекурсии. На свежем boot production connect прошёл, strace не показала mount подложного os-release. При unsafe DNS directory операция отказана.
- VM guard: assert заменён явными проверками до root mutation, включая Python -O. Host driver использует только loopback, task-local key/known_hosts, GlobalKnownHostsFile=/dev/null и не пересылает agent.
- Достоверность lease: уникальные файлы на прогон, свежая успешная пара TCP/UDP перед freeze, сравнение inode namespace приложения и текущего handle, положительные данные после resume. Поле nft expires трактуется в секундах. При живом engine после kernel lease новые samples отрицательные.
- Достоверность logout/crash: точные множества session IDs, свежий положительный трафик перед последним logout, пустое множество и Linger=yes после него. PID проверяются как целые>1. После SIGKILL проверены новый MainPID/generation/health, интервал отказа и данные после предела старой lease.
- Manual stop начинается с реального Ready, его RPC должен завершиться успешно; watcher сохраняет stop6s. Cleanup проверяет коды disconnect/disable/linger и завершает запущенный probe. Финальный lifecycle driver exit0.
- DNS/IPv6/Busy явно проверяются, не просто записываются. Resolver inode совпадает с source, исходный resolver mount сохраняется. getaddrinfo и raw UDP DNS измеряются отдельно; NSS Unix IPC увиден фактически и не объявлен изолированным.

Последние проверки: 46 Rust +4 PTY, fmt, Clippy -D warnings, release build; Python fixtures скомпилированы. Полные VM-прогоны финального binary для VLESS и Hy2, lifecycle, security и failure cases завершились exit0. SHA256 binary совпал с обеими installed копиями guest. Тесты не выполнялись с реальными ключами; host VPN и системная конфигурация не менялись.

Ограничения: app CapBnd сохраняется, действующие capability sets пусты при NNP1; часть расширенной VM-матрицы остаётся не выполнена. Диагностика ns_run может сообщать Engine на spawn/timeout и имеет3s timeout — не блокирующее отличие от прежнего8s run. Эти свойства зафиксированы в контракте/результатах; они не утверждаются владельцем автоматически. Нового независимого полного прохода после интеграции исправлений не было.
