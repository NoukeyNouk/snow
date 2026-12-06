use serde::{Deserialize, Serialize};
use std::fmt;

/// Errors never carry input URI, credential values or untrusted parser messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    InvalidInput,
    Unsupported,
    InvalidName,
    UnsafeStorage,
    CorruptStorage,
    Storage,
    CommitUncertain,
    OutputAfterCommit,
    NetworkUnavailable,
    NotFound,
    Conflict,
    Limit,
    DaemonUnavailable,
    PermissionDenied,
    Protocol,
    Backend,
    Busy,
    NoSession,
    OperationUnconfirmed,
    ResultNotDisplayed,
}

impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::Unsupported => "unsupported_profile",
            Self::InvalidName => "invalid_name",
            Self::UnsafeStorage => "unsafe_storage",
            Self::CorruptStorage => "corrupt_storage",
            Self::Storage => "storage_error",
            Self::CommitUncertain => "commit_uncertain",
            Self::OutputAfterCommit => "output_after_commit",
            Self::NetworkUnavailable => "network_not_implemented",
            Self::NotFound => "not_found",
            Self::Conflict => "revision_conflict",
            Self::Limit => "limit_exceeded",
            Self::DaemonUnavailable => "daemon_unavailable",
            Self::PermissionDenied => "permission_denied",
            Self::Protocol => "protocol_error",
            Self::Backend => "backend_error",
            Self::Busy => "profile_in_use",
            Self::NoSession => "owner_not_logged_in",
            Self::OperationUnconfirmed => "operation_unconfirmed",
            Self::ResultNotDisplayed => "result_not_displayed",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidInput => "Некорректный ключ или обязательное поле; проверьте формат URI.",
            Self::Unsupported => "Комбинация параметров пока не поддерживается; профиль не сохранён.",
            Self::InvalidName => "Имя должно содержать от 1 до 80 символов без управляющих символов и пробелов по краям.",
            Self::UnsafeStorage => "Небезопасное хранилище: проверьте владельца, права, ссылки и родительские каталоги.",
            Self::CorruptStorage => "Каталог повреждён или имеет неизвестный формат; автоматическая перезапись запрещена.",
            Self::Storage => "Не удалось прочитать или записать приватное хранилище.",
            Self::CommitUncertain => "Запись заменена, но её долговечность не подтверждена; перечитайте каталог перед повтором.",
            Self::OutputAfterCommit => "Профиль сохранён, но результат не выведен. Не повторяйте импорт; перечитайте список профилей.",
            Self::NetworkUnavailable => "Подключение и запуск через VPN ещё не реализованы. Доступен offline каталог профилей.",
            Self::NotFound => "Профиль не найден.",
            Self::Conflict => "Ревизия изменилась; перечитайте каталог перед повтором.",
            Self::Limit => "Превышен допустимый размер ввода или каталога.",
            Self::DaemonUnavailable => "Сетевой демон недоступен. Установите и запустите службу Snow Client.",
            Self::PermissionDenied => "Нет полномочий: операция разрешена только назначенному владельцу.",
            Self::Protocol => "Несовместимый или некорректный ответ локального демона.",
            Self::Backend => "Сетевая операция завершилась ошибкой; проверьте этап и состояние через status.",
            Self::Busy => "Профиль используется демоном; сначала выполните disconnect.",
            Self::NoSession => "У владельца нет активной login-сессии; подключение не разрешено.",
            Self::OperationUnconfirmed => "Ответ демона не получен; результат операции неизвестен. Проверьте status и процессы перед повтором.",
            Self::ResultNotDisplayed => "Ответ демона получен, но не выведен. Проверьте status и процессы перед повтором.",
        })
    }
}

impl std::error::Error for Error {}
