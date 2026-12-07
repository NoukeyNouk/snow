# Исправление profile input

Prompt/newline пишутся в /dev/tty; stdout содержит только JSON. Echo выключается до prompt. PTY regression до исправления падала, после проходит; проверяются echo, полный вывод и отсутствие синтетического секрета. JSON diagnostics разделены по action; до sudo нет утверждения о созданном backup. Пройдены5 PTY и19 migration tests, release build и fmt. Повторный независимый проход не выполнялся для экономии ресурса по просьбе владельца. Указание rollback ID в диагностике restore остаётся прежним; используйте явно выбранный --backup при повторе.
