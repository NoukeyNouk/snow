> Исторический материал до итерации 2026-12-06; сохранён без удаления полезного контекста. Актуальные статусы требований и предложений: [PROJECT.md](../PROJECT.md). Утверждения ниже о согласовании в недоступной переписке не являются новым решением владельца.

# Компоненты, маршруты и последовательности

## Существующая система

```mermaid
flowchart LR
    Install[Установщик] --> Units[systemd]
    Switch[Скрипты переключения] --> Config[Активный JSON]
    Switch --> Units
    Units --> Engine[sing-box на хосте]
    Config --> Engine
    Units --> Setup[setup и teardown от root]
    Engine --> Tun[TUN]
    Setup --> NS[Именованный netns и DNS]
    Setup -->|перенос| Tun
    Run[run-vpn] -->|ip netns exec| NS
    Units --> WD[Watchdog]
    WD -->|probe хоста и netns| NS
    WD -->|ограниченный рестарт в auto| Units
    Timer[Таймер правил] --> Compiler[Python и компилятор sing-box]
    Compiler --> Rules[Наборы SRS]
    Rules --> Engine
```

## Предложенные компоненты

Для MVP выбран TUI, варианты GUI и Web на схемах обозначают возможные последующие клиенты. В A стрелки управления ведут от инициатора к исполнителю. Движок переживает закрытие интерфейса.

```mermaid
flowchart LR
    UI[TUI или GUI] --> Core[Библиотека команд]
    Core --> Adapter[Парсер и адаптер движка]
    Core --> DB[JSON профилей]
    Core --> Secrets[Закрытый каталог секретов]
    Core -->|каналы процесса| Helper[Авторизованный помощник]
    Helper --> Unit[Выделенный systemd unit]
    Unit --> Engine[Движок]
    Helper --> Net[netns и DNS]
    Helper -->|вход и сброс прав| App[Приложение пользователя]
```

В B интерфейсы могут открываться независимо друг от друга. Восстановление после пропуска события начинается со снимка службы.

```mermaid
flowchart LR
    CLI[TUI] --> IPC[Unix-сокет]
    GUI[Desktop или локальный web-адаптер] --> IPC
    IPC --> Service[Пользовательская служба]
    Service --> Adapter[Импорт и адаптеры]
    Service --> DB[SQLite]
    Service --> Secrets[Закрытый каталог секретов]
    Service -->|проверяемая команда| Helper[Системный помощник]
    Helper --> Net[netns и launcher]
    Helper --> Units[Экземпляры unit]
    Units --> Engines[Движки]
```

## Маршрут пакета в существующей системе

```mermaid
flowchart LR
    App[Приложение в netns] --> Route[default dev TUN]
    Resolver[DNS из resolv.conf netns] --> Route
    Route --> Tun[TUN в netns]
    Tun --> Box[sing-box в сети хоста]
    Box -->|proxy по умолчанию| VPN[Сервер Hysteria2]
    VPN --> Target[Назначение]
    Box -->|split direct| Target
    Box -->|split block| Drop[Отклонение]
    Box -->|split DNS hijack| DNS[Политика DNS]
    DNS -->|remote DoH через proxy| VPN
    DNS -->|direct DoH| DirectDNS[Прямой резолвер]
    DNS -->|block| Drop
    Host[Другое приложение хоста] --> HostRoute[Обычный маршрут хоста]
```

Для DNS через proxy конечным назначением за VPN будет удалённый резолвер. Правила и их порядок заданы в [routing_fragment](../../../Mega_vpn/routing/policy.py#L40).

## Импорт одиночного ключа в предлагаемом клиенте

```mermaid
sequenceDiagram
    actor U as Пользователь
    participant UI as Интерфейс
    participant C as Ядро
    participant A as Адаптер
    participant K as Приватные файлы секретов
    participant P as Профили
    U->>UI: Вставить ключ
    UI->>C: Импортировать
    C->>A: Разобрать URI и проверить параметры
    alt Ошибка или неизвестный режим
        C-->>UI: Поле и причина без исходного URI
    else Допустимая комбинация
        C-->>UI: Предпросмотр без секрета
        U->>UI: Сохранить
        UI->>C: Подтвердить
        C->>K: Создать секрет
        K-->>C: Ссылка
        C->>P: Сохранить ревизию со ссылкой
        alt Сохранено
            C-->>UI: ID профиля
        else Сбой записи
            C->>K: Освободить новую ссылку
            C-->>UI: Ошибка сохранения
        end
    end
```

## Подключение и запуск приложения в варианте A

```mermaid
sequenceDiagram
    participant U as UI
    participant C as Ядро пользователя
    participant H as Помощник
    participant S as systemd и движок
    participant N as netns
    U->>C: Подключить ID и ревизию
    C->>H: План и секрет через закрытый канал
    H->>H: Проверить UID и план, взять lock
    H->>S: Проверить конфиг и запустить
    S-->>H: TUN создан
    H->>N: Привязать TUN, маршрут и DNS
    H->>N: Проверить маршрут и связь
    alt Готово
        H-->>C: Сессия и ревизия готовы
        U->>C: Запустить приложение с argv
        C->>H: Запуск в выбранной сессии
        H->>H: Проверить владельца и готовность
        H->>N: Войти, сбросить права, exec
    else Ошибка этапа
        H->>S: Остановить неудачный экземпляр
        H->>N: Сохранить изоляцию и убрать новые ресурсы
        H-->>C: Этап и результат отката
        C-->>U: Ошибка, запуск закрыт
    end
```

## Предложенные состояния сессии

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Preparing: connect
    Preparing --> Checking: сеть настроена
    Preparing --> Failed: отказ настройки
    Checking --> Ready: проверка пройдена
    Checking --> Failed: истёк срок
    Ready --> Degraded: проверка не прошла
    Degraded --> Ready: связь восстановлена
    Degraded --> Preparing: разрешена попытка восстановления
    Ready --> Stopping: disconnect или switch
    Degraded --> Stopping: disconnect
    Preparing --> Stopping: отмена
    Checking --> Stopping: отмена
    Failed --> Stopping: очистка
    Stopping --> Idle: остановлено
    Stopping --> Failed: сбой очистки
```

Внешний трафик приложений и новые запуски разрешены только в Ready. При потере готовности блокировка распространяется на direct и DNS. Приложения остаются открытыми при stop и switch. При switch после Stopping → Idle начинается Preparing для выбранной ревизии. Для отката старая ревизия проходит ту же проверку. Idle допускает сохранённый изолированный netns с живыми приложениями. После аварии управления состояние вычисляется повторно по ресурсам и журналу операции.
