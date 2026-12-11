# Проект VPN-клиента

Цель — превратить существующий Linux netns launcher в управляемый клиент: импорт профилей, выбор сервера, подключение, запуск отдельных приложений, состояние и диагностика без участия AI. Первоначальная платформа — Arch Linux с systemd. Развивать существующие работающие части там, где это оправдано; переписывание всего проекта не принято.

## Карта и доказательства

- Рабочая область нового Rust-клиента: `/home/noukey/Documents/snow-client`. Созданы Cargo-проект, library/CLI/TUI, root daemon/Linux backend, systemd templates и тесты D01/D02. Ветки Gitflow: `main`, `develop` и `feature/*`.
- Существующая реализация: `../Mega_vpn`, Git HEAD `611892933e59f6c3c6d0be004ce8ae62d8e4e8ec`. В рабочей копии также есть неотслеживаемые `prompt.md` и `scripts/switch-split.sh`; последний участвует в статическом аудите. HEAD поэтому не описывает весь исследованный снимок.
- [OPEN_QUESTIONS_ANSWERS.md](OPEN_QUESTIONS_ANSWERS.md) — новый переданный владельцем набор ответов Q1–Q10, актуальное основание согласованных продуктовых решений. Его явные ответы учитываются как текущий источник; старые ссылки внутри не превращаются задним числом в независимое подтверждение. Файл сохранён без изменений.
- [answers.md](../answers.md) — первоначальные сохранённые ответы владельца. «+» относится к прежним вопросам; исходные формулировки восстановлены только из старой сводки. Прямые текстовые ответы достовернее реконструкции.
- Семь `architecture/0*.md` сохранены как исторические материалы. Ссылки на недоступную переписку в них не являются новым подтверждением решения.
- Первоначальный [BOOTSTRAP.md](../BOOTSTRAP.md) применён однократно; дальнейшая работа опирается на постоянные инструкции и актуальный статус.

Первоначальное исследование статическое; D01/D02 дополнены тестами кода и синтетическим sing-box config check. На основном хосте новые службы не устанавливались. D03 выполнил реальные базовые соединения в отдельной VM; полное отсутствие утечек не заявляется. Секреты и `.local-stage` не исследовались; конфигурации с доступом не публикуются. Локальные ссылки на `Mega_vpn` требуют сохранения соседнего каталога.

## Реализация

[README](../README.md) — сборка, запуск, ограничения и проверки; `src/` — Rust library и binary, `tests/` — синтетические проверки и PTY smoke. Предыдущие отчёты описывают исследованный снимок и не заменяют текущее состояние разработки.

## Каноническая документация

| Документ | Назначение |
|---|---|
| [REQUIREMENTS.md](REQUIREMENTS.md) | Требования, источник и статус согласования |
| [ARCHITECTURE.md](ARCHITECTURE.md) | Предлагаемое направление, границы и нерешённые риски |
| [CONTRACTS.md](CONTRACTS.md) | Статус контрактов и что требуется определить после согласования |
| [TASKS.md](TASKS.md), [PROGRESS.md](PROGRESS.md) | Готовность работ и разрешённый следующий шаг |
| [OPEN_QUESTIONS.md](OPEN_QUESTIONS.md) | Вопросы для владельца, альтернативы и рекомендации |
| [CURRENT_STATE.md](architecture/CURRENT_STATE.md) | Единая модель AS-IS |
| [OPTIONS.md](architecture/OPTIONS.md), [UI_OPTIONS.md](architecture/UI_OPTIONS.md) | Сравнение архитектуры и интерфейсов |
| [DIAGRAMS.md](architecture/DIAGRAMS.md) | AS-IS и концептуальные TO-BE диаграммы |
| [SECURITY.md](architecture/SECURITY.md), [MIGRATION.md](architecture/MIGRATION.md) | Границы безопасности и возможная последовательность развития |
| [network.md](architecture/research/network.md), [protocols.md](architecture/research/protocols.md), [software.md](architecture/research/software.md), [security.md](architecture/research/security.md) | Четыре индивидуальных отчёта |
| [codex-environment.md](architecture/research/codex-environment.md) | Проверка механизмов/моделей и ограничений конфигурации |
| [ADR-001](architecture/decisions/ADR-001-process-and-privileges.md), [ADR-002](architecture/decisions/ADR-002-profile-and-backend.md), [ADR-003](architecture/decisions/ADR-003-language-and-storage.md), [ADR-004](architecture/decisions/ADR-004-ui.md) | A и TUI: ADR-001/004 Accepted в пределах ответов Q5/Q8; ADR-003 принят в части Rust и приватных файлов, модель профиля ADR-002 и формат каталога остаются предложениями |
| [URI D01](architecture/research/import-iteration-02.md), [code review D01](architecture/reviews/iteration-02.md), [обработка](architecture/reviews/iteration-02-response.md) | Ограниченное исследование и независимое ревью первой реализации |
| [ADR-005](architecture/decisions/ADR-005-daemon-connect.md), [исследование D02](architecture/research/daemon-iteration-03.md), [ревью](architecture/reviews/iteration-03.md), [обработка](architecture/reviews/iteration-03-response.md), [план VM](architecture/testing/daemon-vm.md) | Proposed устройство daemon/connect, независимая оценка, исправления и ещё не выполненная сетевая проверка |
| [VM D03](architecture/testing/daemon-vm-results.md), [ревью](architecture/reviews/iteration-04.md), [ответ](architecture/reviews/iteration-04-response.md), [инструменты](../scripts/vm/README.md) | Реальные VLESS/Hy2, исправления DNS/ip namespace, результаты и ограничения стенда |
| [Установка из GitHub](../README.md#установка-из-github-releases), [рецепт пакета](../packaging/arch/PKGBUILD), [сборка выпуска](../.github/workflows/arch-release.yml) | Отдельная установка для Arch x86_64 через pacman |
| [Установка и rollback](../scripts/deploy/README.md), [legacy map](architecture/research/legacy-cutover.md), [ревью](architecture/reviews/iteration-05.md), [ответ](architecture/reviews/iteration-05-response.md) | D04: скрипты для самостоятельного запуска владельцем,17 offline tests; реальное переключение не выполнялось |
| [iteration-01.md](architecture/reviews/iteration-01.md), [iteration-01-response.md](architecture/reviews/iteration-01-response.md) | Независимая оценка и обработка девяти замечаний |

## Право принятия решений

Владелец утверждает существенные архитектурные решения и даёт разрешение на реализацию. Координатор проверяет совместимость предложений, сохраняет доказательства и рекомендует варианты. Исследователи не утверждают требования. После завершения этапов 1–4 владелец явно разрешил разработку. D01 реализует offline импорт/каталог/TUI, D02 добавляет daemon/IPC/connect/launch с рабочими контрактами в CONTRACTS.md. Базовый kernel/systemd datapath проверен в отдельной VM; оставшиеся варианты и host install не выполнены; рабочая сеть и прежний клиент не меняются.

Созданы 24 перечисленных документа в `docs/`, [постоянные инструкции](../AGENTS.md) и [проектный ресурсный config](../.codex/config.toml). Семь прежних `0*.md` не удалены; добавлено только уведомление об историческом статусе. `BOOTSTRAP.md` и `answers.md` не изменены. Глобальный config и прежний клиент не менялись.
