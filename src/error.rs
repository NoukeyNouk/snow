use std::fmt;

/// Errors never carry input URI, credential values or untrusted parser messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        })
    }
}

impl std::error::Error for Error {}
