# Обработка code review D01

Исходное [ревью](iteration-02.md) относится к feature commit `5abe7fe`; номера строк в нём сохранены как снимок до исправлений. Проверялись только offline импорт/каталог/UI. Исправления интегрировал и проверил координатор; второго независимого прохода не было.

| Замечание | Применённое исправление | Регрессионное доказательство |
|---|---|---|
| P1: метка повторяет секрет/URI | Недоверенная метка с URI, credential, управляющими/bidi символами заменяется безопасным локальным именем; summary и Profile Debug редактируют старые метки; явные credential-имена не сохраняются | `unsafe_or_long_uri_labels_fall_back_without_blocking_connections`, `public_view_and_debug_sanitize_old_secret_labels` |
| P1: публикация 0400 при umask | Fchmod точных 0600 на собственных новых lock/temp FD; новые каталоги получают 0700. Существующие файлы с неожиданными правами по-прежнему отклоняются | `restrictive_umask_does_not_publish_unreadable_state`: 0200/0777, существующий и новый многоуровневый каталог |
| P2: stdout после успешного commit | Отдельный код `output_after_commit`, постоянное сообщение о сохранённом профиле, flush результата проверяется | `broken_stdout_is_distinct_from_a_failed_commit`: закрытый pipe и ровно один сохранённый профиль |
| P2: URL-нормализация меняет смысл | Проверка raw authority/path, порта и разделителей до Url; raw Hy2 userinfo сохраняется целиком, VLESS запрещает colon даже при пустой парольной части. Percent-encoded домены отклоняются | `raw_authority_is_checked_before_url_normalization` |
| P2: durability новых компонентов | После создания/настройки компонента синхронизируется его родитель; final catalog fsync выполняется после rename | Многоуровневое создание в umask-регрессии. Проверка отключения питания не выполнялась; остаётся системной предпосылкой файловой системы |
| P2: длинный фрагмент блокирует import/replace | Валидность соединения отделена от необязательной метки; некорректная метка даёт fallback | `empty_xdg_falls_back_to_home_and_long_fragment_can_be_overridden`, импорт без фрагмента с длинным domain |
| P3: SIGTERM/лимит скрытого ввода | RAII termios guard, bounded reader и signal notification thread; синхронизация исключает вход в raw между восстановлением и завершением | PTY: внешний SIGTERM, Ctrl+C, обычный ввод, oversized paste |
| P3: пустой XDG | Пустой XDG_DATA_HOME использует HOME fallback; относительное непустое значение не принимается | CLI-регрессия с приватным HOME |
| P3: bidi в терминале | Bidi/control-метки не выводятся; необязательная метка заменяется, явно заданное unsafe имя отклоняется | Import/store регрессии U+202E и ESC |

Проверки после исправлений: 23 Rust-теста (7 CLI, 8 импорт, 8 хранилище), 4 PTY-теста; форматирование и strict Clippy. Все credentials синтетические, данные только во временных каталогах. Сеть, прежний VPN-клиент и системная конфигурация не менялись.

Остаточные ограничения: plaintext JSON, отсутствие zeroize/шифрования, незащищённость от root/того же UID, приватные temp после аварии, отсутствие power-loss эксперимента и engine/network compatibility tests. D01 не предоставляет active session, connect, systemd, launcher или traffic enforcement. Следующая вертикаль должна ввести pinning активной ревизии и авторизацию до появления реальных сетевых операций.
