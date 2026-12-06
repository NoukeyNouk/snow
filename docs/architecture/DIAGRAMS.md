# Архитектурные диаграммы

AS-IS следует статическому [аудиту](CURRENT_STATE.md). Выбор A/TUI подтверждён [ответами Q5/Q8](../OPEN_QUESTIONS_ANSWERS.md). Взаимодействия TO-BE ниже концептуальны и Proposed; они не являются утверждёнными методами API или готовым механизмом защиты.

## AS-IS: компоненты

```mermaid
flowchart LR
    Installer[install-services] --> Units[systemd units]
    Switch[switch scripts] --> Config[Общий engine JSON]
    Switch --> Units
    Units --> Engine[sing-box в host netns]
    Config --> Engine
    Units --> Setup[root setup и teardown]
    Setup --> NS[app netns и resolver file]
    Engine --> Tun[TUN]
    Setup -->|перенос интерфейса| Tun
    Run[run-vpn argv] -->|sudo и ip netns exec| App[Приложение в netns]
    Units --> WD[watchdog]
    WD -->|probe host и netns| NS
    WD -->|auto recovery| Units
    Timer[Таймер правил] --> Rules[Python compiler и SRS]
    Rules --> Engine
```

## AS-IS: путь пакета

```mermaid
flowchart LR
    App[Сокет приложения] --> Route[IPv4 default route app netns]
    DNS[DNS приложения] --> Route
    Route --> Tun[TUN в app netns]
    Tun --> Engine[sing-box с host-side сокетами]
    Engine -->|proxy| VPN[VPN сервер]
    VPN --> Target[Назначение]
    Engine -->|split direct| Target
    Engine -->|block| Drop[Отказ]
    Engine --> PolicyDNS[split DNS policy]
    PolicyDNS -->|remote| VPN
    PolicyDNS -->|direct| Resolver[Прямой резолвер]
    Host[Другие приложения хоста] --> HostRoute[Обычная сеть хоста]
```

Системный resolver/портал/существующий GUI-процесс могут выполнить запрос с хоста; этот обход не изображён как обычный IP-путь приложения, поскольку это другой процесс.

## TO-BE: простые альтернативы M, L, D

```mermaid
flowchart TB
    subgraph M[Монолит M]
        MUI[UI и сценарии и сеть] --> MEngine[Движок]
        MUI --> MStore[Каталог]
    end
    subgraph L[Модули L в одном процессе]
        LUI[UI] --> LCore[Сценарии]
        LCore --> LProfiles[Профили и storage]
        LCore --> LBackend[Backend и network adapter]
    end
    subgraph D[Daemon D]
        DUI[UI] --> DIPC[Локальное IPC]
        DIPC --> DCore[Daemon и состояние]
        DCore --> DStore[Каталог]
        DCore --> DNet[Системные операции]
    end
```

L задаёт направления зависимостей, но не границу привилегий. D также требует отдельного решения о сетевых полномочиях.

## TO-BE: выбранный вариант A

```mermaid
flowchart LR
    UI[CLI или TUI] --> Core[Модульные прикладные сценарии]
    Core --> Profile[Импорт и профили]
    Core --> Store[Приватный каталог и секреты]
    Core --> Backend[Проверка возможностей backend]
    Core -->|авторизованный запрос| Ops[Узкая системная часть]
    Ops --> Worker[Операция под systemd]
    Worker --> Engine[Engine unit]
    Worker --> Net[netns DNS и enforcement]
    Ops --> Launcher[Вход в netns и сброс прав]
    Launcher --> App[Приложение пользователя]
    Monitor[Независимый monitor под systemd] -->|proxy health| Engine
    Monitor -->|результат текущего поколения| Ops
    Ops -->|единый авторитет допуска| Net
    Worker --> State[Учёт ресурсов и операции]
```

Точка enforcement и отзыв разрешения при падении monitor — нерешённые технические вопросы. Ops — логический единый авторитет переходов, а не требование ещё одного процесса. Worker переживает UI, но не сохраняет право открыть сеть после завершения согласованного user lifecycle. Только актуальные поколение намерения, datapath и policy допускают результат probe.

## TO-BE: рассмотренная альтернатива B

```mermaid
flowchart LR
    UI[CLI TUI GUI] --> IPC[Unix IPC с проверкой владельца]
    IPC --> Daemon[User daemon и очередь]
    Daemon --> Profiles[Профили backend и каталог]
    Daemon -->|ограниченные операции| Helper[Системная часть]
    Helper --> Units[systemd engine и worker]
    Helper --> Net[netns DNS enforcement launcher]
    Monitor[Независимый контроль] -->|актуальное поколение проверки| Helper
    Units --> Engine[Движок]
    Monitor -->|proxy health| Engine
```

## TO-BE: импорт ключа

```mermaid
sequenceDiagram
    actor Owner as Пользователь
    participant UI as UI
    participant Core as Прикладная логика user
    participant Parser as Парсер протокола
    participant Store as Профили и секреты
    Owner->>UI: Ввести URI без argv и истории
    UI->>Core: Передать ввод
    Core->>Parser: Разобрать и проверить поддержку
    alt Неверный или неподдерживаемый ввод
        Parser-->>Core: Безопасная причина отказа
        Core-->>UI: Ошибка без URI и секрета
    else Допустимо
        Core-->>UI: Предпросмотр без секрета
        Owner->>UI: Сохранить
        UI->>Core: Подтверждение
        Core->>Store: Опубликовать согласованную ревизию
        Store-->>Core: Сохранено или прежняя версия сохранна
        Core-->>UI: Результат
    end
```

## TO-BE: подключение

```mermaid
sequenceDiagram
    participant UI as UI и user core
    participant Ops as Системная операция
    participant Net as netns и enforcement
    participant Engine as systemd engine
    participant Monitor as Monitor
    UI->>Ops: Подключить выбранную ревизию
    Ops->>Ops: Авторизовать текущее намерение и отозвать прежнее поколение
    Ops->>Net: Подтвердить владельца и закрыть app egress
    Ops->>Engine: Подготовить проверенный конфиг и запустить
    Ops->>Net: Привязать TUN и DNS
    Monitor->>Engine: Проверить VPN путь текущего datapath
    Monitor->>Ops: Результат с привязкой к намерению и policy
    Ops->>Ops: Проверить актуальность поколения и user lifecycle
    alt Проверка успешна и полномочия актуальны
        Ops->>Net: Разрешить согласованную политику
        Ops-->>UI: Наблюдаемая готовность
    else Отказ или устаревший результат
        Ops->>Net: Подтвердить отзыв допуска
        Ops->>Engine: Остановить неудачный экземпляр
        Ops-->>UI: Ошибка и подтверждённая изоляция либо IsolationUnknown
    end
```

Проверка VPN должна быть возможна при закрытой пользовательской сети и не попадать в direct; конкретный канал и порядок предстоит проверить на стенде. После logout/отзыва актуального user lifecycle поздний worker/probe не открывает сеть. Подготовка DNS должна работать и для живых старых процессов с удерживаемыми bind mounts/кешами.

## TO-BE: запуск приложения

```mermaid
sequenceDiagram
    participant UI as UI и user core
    participant Launcher as Доверенный launcher
    participant State as Владение и готовность
    participant App as Новый процесс
    UI->>Launcher: Запустить argv в выбранной сессии
    Launcher->>State: Проверить UID и актуальную готовность
    alt Не готово или нет полномочий
        Launcher-->>UI: Отказ запуска
    else Допустимо
        Launcher->>Launcher: Войти в окружение сессии
        Launcher->>Launcher: Сбросить группы caps UID и закрыть служебные FD
        Launcher->>App: exec argv под UID пользователя
        App-->>UI: Результат запуска
    end
```

Гонка launch/stop не должна открывать сеть: даже разрешённый до stop запуск остаётся внутри контролируемого netns. По Q7 сохраняется обычное пользовательское поведение run-vpn с графическим сеансом/D-Bus. Существующий host-процесс и ранее открытые пользовательские network FD/stdio сохраняют свою сетевую привязку и не входят в расширенную гарантию изоляции. Закрытие служебных FD не объявляется защитой от этих исключённых сценариев.

## TO-BE: отключение

```mermaid
sequenceDiagram
    participant UI as UI и user core
    participant Ops as Системная операция
    participant Net as Enforcement и netns
    participant Engine as Engine unit
    participant App as Живые приложения
    UI->>Ops: Отключить сессию
    Ops->>Ops: Проверить владельца и инвалидировать прежнее поколение
    Ops->>Net: Отозвать допуск и запретить новые launch
    Ops->>Engine: Закрыть host-side потоки и остановить владельцев
    Ops->>Net: Проверить фактическое закрытие egress
    alt Изоляция подтверждена
        Ops->>Net: Убрать только свои освобождённые ресурсы
        Note over Net,App: Netns с живыми процессами сохраняется закрытым
        Ops-->>UI: Остановлено либо ошибка cleanup с подтверждённой изоляцией
    else Закрытие не подтверждено
        Ops->>Ops: IsolationUnknown и восстановление без нового открытия
        Ops-->>UI: Ошибка без обещания успешного stop
    end
```

## TO-BE: состояния сессии

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Preparing: connect
    Preparing --> Checking: ресурсы готовы
    Preparing --> Failed: ошибка при подтверждённой изоляции
    Checking --> Ready: подтверждён proxy health
    Checking --> Failed: ошибка при подтверждённой изоляции
    Ready --> Isolated: подтверждён отзыв готовности
    Ready --> IsolationUnknown: отзыв не подтверждён
    Isolated --> Checking: повторная проверка
    Ready --> Stopping: disconnect или switch
    Isolated --> Stopping: disconnect или switch
    Failed --> Stopping: очистка
    Preparing --> Stopping: отмена
    Checking --> Stopping: отмена
    Stopping --> Idle: остановлено
    Stopping --> Failed: ошибка cleanup при закрытой сети
    Stopping --> IsolationUnknown: закрытие не подтверждено
    Preparing --> IsolationUnknown: изоляция неизвестна
    Checking --> IsolationUnknown: изоляция неизвестна
    IsolationUnknown --> Isolated: закрытие подтверждено
    Idle --> Preparing: новая ревизия или автоматический возврат к A
```

По Q3 при неудаче переключения на B автоматически предпринимается возврат к A с повторной проверкой; при отказе обоих серверов сеть остаётся изолированной, результат виден в TUI. Конкретные таймауты и механизм восстановления ещё проектируются.

`Idle` может содержать живые приложения без сети. Авторизация внешнего app-трафика возможна только при актуальном `Ready`; неизвестный/просроченный статус запрещает новое открытие и launch. `IsolationUnknown` не доказывает физическую блокировку, в отличие от `Isolated`/изолированной ошибки cleanup. Физическая недоступность сервера обнаруживается с задержкой, и до её обнаружения логическое `Ready` может быть устаревшим. Это предмет Q2, а не гарантия мгновенного перехода.

## TO-BE: границы привилегий

```mermaid
flowchart TB
    Input[Недоверенный URI] --> Parser
    subgraph User[UID владельца без сетевых capabilities]
        Parser[Parser и application core]
        UI[UI]
        Store[Приватные профили и secrets]
        App[Пользовательское приложение]
        UI --> Parser
        Parser --> Store
    end
    Parser -->|ограниченный авторизованный запрос| Gate[Проверка UID и полномочий]
    subgraph System[Ограниченная системная доверенная часть]
        Gate --> Ops[Владение сетью и launcher]
        Ops --> Net[netns DNS enforcement]
        Ops --> Units[systemd units]
    end
    Units --> Engine[Отдельный engine UID с необходимыми правами]
    Ops -->|войти затем сбросить права| App
    IPC[Host desktop IPC] -.->|отдельная граница угроз| App
```
