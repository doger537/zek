# Phase 1 — запуск, восстановление и приёмка

**Реализация P1.1–P1.5 готова к ручной LAN-приёмке.** Пользователь отложил её и разрешил начать Phase 2. Автоматические проверки на одном Windows-компьютере не заменяют проверку двух физических устройств и platform builds.

## 1. Что запускается

`target/debug/las-desktop.exe` — standalone debug desktop с встроенным frontend. Сборка: `npm ci`, `npm run desktop:build`. Rust compiler/C++ prerequisites — [development](development.md).

Host стартует **только по кнопке**. Default bind `127.0.0.1`, port 8000. Port 0 допустим для тестов/автовыбора, реальный port показывается в UI. После перезапуска Host нужно запустить заново; комнаты/история и TLS identity остаются. Никакие project scripts/LLM не запускаются.

## 2. Два компьютера в LAN или VPN

### На компьютере Host

1. Открыть «Локальные комнаты», создать комнату/владельца.
2. Открыть «Командное подключение».
3. Указать **Bind IP** доступного LAN/VPN-интерфейса (например `192.168.1.15`). Можно `0.0.0.0`, но это открывает все IPv4-интерфейсы — предпочтителен конкретный адрес.
4. В «Имя или IP в сертификате» указать **точный адрес, который введёт клиент**, например `192.168.1.15` или согласованное DNS-имя. `0.0.0.0` не адрес для подключения.
5. Подтвердить выбранный LAN bind. Если ранее был выпущен сертификат для `127.0.0.1`, отдельно подтвердить замену сертификата; старые клиенты должны будут доверить новый PEM заново.
6. Нажать «Запустить Host»; убедиться, что UI показал фактический HTTPS-адрес и public PEM. Занятый порт — ошибка, не ложный Online.
7. При запросе Windows Firewall разрешать доступ только осознанно для нужного профиля/приложения. Приложение само правила не меняет. Не открывать порт в интернет и не настраивать router port forwarding.
8. Выбрать комнату и роль, выдать одноразовое приглашение на 10 минут.

### На компьютере клиента

1. Запустить **своё** desktop-приложение и открыть «Командное подключение».
2. Ввести HTTPS-адрес Host, public PEM, invitation code и имя.
3. Получить PEM по независимому доверенному каналу и сверить **весь сертификат**, а не только имя файла. Встроенного TOFU/игнорирования TLS ошибок нет.
4. Подтвердить доверие и нажать «Подключиться защищённо».
5. Увидеть сетевую комнату, своё имя/роль и реальный статус `online`. Отправить сообщение; успешный ответ означает SQLite commit на Host.

Создание локальной комнаты на клиенте не требуется. Локальные записи участников из P1.2 не являются приглашением и не регистрируют сетевую identity. Redeem создаёт нового участника, device ID и session. Device ID — идентификатор регистрации, не hardware attestation.

## 3. Роли и отзыв

Preset-роли: Host, Team Lead, Developer, Reviewer, Observer. Пока одна роль/member, без произвольных permission sets. Host owner identity не выдаётся через invitation. Observer читает, но не пишет; Lead может переименовать комнату, но не управлять чужими membership. Edit сообщения — только автор. Все проверки выполняются на Host, не только через disabled UI.

В «Локальные комнаты» владелец меняет preset-роль существующего участника и отзывает доступ. Отзыв автоматически отзывает его sessions. Активный WSS перестаёт получать новые данные, клиент сбрасывает cached projection и показывает `access_denied`. Ранее отправленные байты нельзя физически забрать из памяти/сети клиента.

«Отозвать приглашения комнаты» отзывает ещё неиспользованные invites, но **не** существующие sessions. «Выйти и отозвать сессию» отзывает текущую session на Host и удаляет её OS keyring credential. «Обновить сессию» ротирует credential; повтор старого refresh отзывает family. При неоднозначном timeout refresh не повторяется автоматически — может потребоваться новое приглашение.

Если Host недоступен или сертификат заменён и logout не удаётся, можно явно подтвердить **локальное забывание** подключения. Оно удаляет local credential/metadata, но не выдаётся за remote revoke: owner должен отозвать membership на Host либо дождаться 24-часового expiry.

## 4. Переподключение и история

WSS передаёт durable journal events; ACK — только после успешного snapshot apply. Snapshot→subscribe не имеет окна потери событий, так как replay идёт из SQLite. После обрыва клиент показывает reconnecting и повторяет подключение с задержкой до 15 секунд. Подтверждённые данные остаются на Host; offline-отправка не имитируется.

После client restart snapshot строится заново, credential восстанавливается из OS keyring. Cursor не хранится отдельно от projection. После Host restart запустить Host на прежнем адресе/port и с прежним PEM; клиенты переподключатся. Повтор команды с тем же ID возвращает прежний receipt, не второе сообщение. UI сохраняет ID retry только в текущем смонтированном экране; после закрытия окна неотправленный draft/pending intent не считается durable queue. При неопределённом результате сначала проверить историю, не пересылать текст как новую команду вслепую.

Snapshot показывает последние 100 сообщений и флаг более старых. Полная pagination ещё не реализована; сами данные не удаляются. Presence — только активные WSS/ACK, не наличие member record. Владелец, работающий через локальный UI, не выдаётся за сетевого Online-участника.

## 5. Хранение и доверие OS

Tauri data directory: на Windows обычно `%LOCALAPPDATA%\studio.localai.desktop.dev`:

- `workspace.sqlite` (+ `-wal`, `-shm`) — комнаты, chat, события, dedup, invitation/session **verifiers**, security audit.
- `host-certificate.json` — public PEM, SAN names и ссылка UUID на OS keyring.
- `connections.json` — endpoint/public PEM и IDs, **без credentials**.
- Private TLS key и клиентские credentials — Windows Credential Manager; на других ОС предусмотрен keyring backend, но сборки/проверки ещё не выполнены.

Нет plaintext fallback, `.env` с ключами или browser localStorage credentials. SQLite **не зашифрован**: chat/source data не secret store. Владелец OS может читать собственную БД и credential store; RBAC не является защитой от администратора этой ОС.

Не переносить public metadata, выдавая их за полноценный перенос identity: private key остаётся в OS store. Если OS store утерян/недоступен — отказ без сохранения секретов открытым текстом; требуется новая identity/приглашение. Неполный/повреждённый metadata не восстанавливается молча.

## 6. Backup/restore

Не копировать один `workspace.sqlite`, пока активен WAL. Native owner CLI поддерживает consistent online backup через SQLite `VACUUM INTO`; destination должен быть новым файлом:

```powershell
cargo run -p las-host-cli -- --database "$env:LOCALAPPDATA\studio.localai.desktop.dev\workspace.sqlite" backup --destination "C:\Backups\las-room-backup.sqlite"
```

Parent directory создайте заранее. База backup содержит контент комнаты и verifiers — защищайте её OS permissions. Private keys в неё не входят.

Восстановление — **только в новый файл**, не поверх работающего Host:

```powershell
cargo run -p las-host-cli -- --database "C:\Backups\las-room-restored.sqlite" restore --source "C:\Backups\las-room-backup.sqlite"
```

Restore проверяет SQLite integrity, применяет совместимые migrations, отзывает **все восстановленные sessions и invitations**, чтобы backup не воскрешал ранее отозванный доступ. Чат/membership/history сохраняются. Для использования восстановленной БД desktop: остановить все процессы приложения, сохранить текущие `.sqlite/-wal/-shm` в отдельное безопасное место, затем вручную разместить восстановленную БД как `workspace.sqlite` в app data directory. Не смешивать WAL старой базы с новым файлом. Host TLS key восстанавливается отдельно из OS store либо выпускается новый сертификат с повторным доверием клиентов.

## 7. Автоматические проверки

```sh
npm test
npm run test:ui
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
npm run desktop:build
npm run test:desktop
npm run test:network
```

`test:network` — **два реальных Windows desktop-процесса** с разными SQLite, keyring entries и WebView profiles. Проверяет HTTPS/WSS, trust, чат в обе стороны, presence, host/client restarts, credential restore, rotation, Observer, live revoke и logout. Это не LAN на двух компьютерах. Тесты используют временный loopback CDP; не вводить в тестовые окна реальные секреты.

## 8. Ручная приёмка P1.6 — ещё не выполнена

- [ ] Два физических компьютера в LAN/VPN, доверенный PEM, реальный IP, без disable TLS verification.
- [ ] Сообщения в обе стороны, видимость участников и права Observer.
- [ ] Обрыв сети клиента → reconnect → нет пропусков подтверждённой истории.
- [ ] Перезапуск Host на прежнем адресе → история/сессии восстанавливаются.
- [ ] Отзыв активного участника прекращает новое чтение/запись.
- [ ] Backup/restore по инструкции на отдельной копии данных.
- [ ] Linux/macOS build и platform smoke перед заявлением кроссплатформенной готовности.

До выполнения этой проверки Phase 1 не объявляется полностью принятой. TLS/HTTP limits и тесты — инженерная проверка, не независимый security audit или гарантия отсутствия любых уязвимостей.
