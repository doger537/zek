# Phase 1: сетевой контракт и границы реализации

Статус: P1.3–P1.5 проверены автоматическими Windows-тестами. P1.6 ожидает ручной LAN/platform приёмки; [инструкция](../phase1-acceptance.md). Пользователь разрешил начать Phase 2 до ручной проверки.

## Доверие и секреты

Host использует TLS через rustls. Самоподписанный сертификат с SAN выбранного IP/DNS генерируется библиотекой rcgen; сертификат публичный, private key хранится только в OS credential store через keyring. Клиент получает PEM сертификата хоста по независимому доверенному каналу и добавляет его в отдельное TLS trust store **без отключения проверки имени/срока/подписи**. Автоматического доверия неизвестному сертификату нет. Смена сертификата требует повторного явного доверия.

Для смены IP/DNS owner может явно подтвердить замену сертификата в форме запуска **остановленного** Host. Новый private key сначала сохраняется в OS store, public metadata заменяются, прежний key удаляется best-effort. Старые клиентские roots намеренно не принимают новый сертификат; клиенты выходят/подключаются заново с проверенным новым PEM. Rooms/история при ротации не удаляются.

Desktop работает через Rust HTTP/WSS client, не browser fetch. Bearer credentials, PEM private key не передаются renderer и не записываются в SQLite/logs. Invite показывается владельцу для передачи пользователю; вводится при подключении. Сессионный credential — случайные 32 байта из системного CSPRNG, в БД только SHA-256 verifier стандартной библиотекой sha2. Клиентский token — OS keyring, без plaintext fallback. Public connection metadata может храниться в SQLite/JSON без token. Если OS store недоступен, подключение/host startup возвращает явную ошибку.

Нельзя считать room/member/device IDs credentials. Principal для network command определяется только сессией; membership и session revocation проверяются **в той же транзакции**, что query/mutation/dedup. Локальный административный bootstrap из P1.2 остаётся отдельным интерфейсом владельца OS.

## Сессии и приглашения

- Local owner создаёт приглашение с preset role (не Host), TTL 10 минут, random token verifier, single-use atomic consume.
- Redeem создаёт membership/device/session и event/audit атомарно. Отозванный/истёкший invite не работает. Повтор redeem не возвращает credential: при потере ответа хозяин выдаёт новое приглашение.
- Session credential живёт 24 часа, может быть явно отозван (logout/member revoke). Refresh ротирует его; старый verifier хранится как used. Повтор старого refresh отзывает session family. Автоматического retry неоднозначного refresh нет.
- Если удалённый logout невозможен, пользователь может отдельно подтвердить local-only forget. Это **не remote revoke**; owner отзывает membership или credential истекает через 24 часа. UI предупреждает об этом явно.
- Устройства получают UUID от host; это идентификатор зарегистрированного клиентского сеанса, не hardware attestation/доказательство владения ключом устройства. Credential в OS store является средством входа.
- Все timestamps/expiry проверяются host clock. Expiry/revoke проверяются при каждом запросе, replay и heartbeat. In-flight данные, уже отправленные до commit отзыва, физически нельзя отозвать из сети; после обнаружения revoke новых событий не отправлять.

## Room API v1

OpenAPI: `contracts/room/openapi.json`. Wire types в `las-protocol`. HTTPS only, JSON, no wildcard CORS; browser Origins отклоняются (native-only transport Phase 1). Secrets только в POST body при redeem/refresh или Authorization header; никогда URL/query.

- `GET /health/live`: минимальный liveness, без секретов/состояния.
- `POST /api/v1/invitations/redeem`: invite, display_name → session credential/room/member/device IDs, expiry.
- `POST /api/v1/sessions/refresh`: текущий bearer → новый credential.
- `DELETE /api/v1/sessions/current`: logout/revoke.
- `GET /api/v1/rooms/{room_id}/snapshot`: разрешённый snapshot+watermark.
- `POST /api/v1/rooms/{room_id}/commands`: command_id и typed RoomCommand; actor отсутствует.
- `GET /api/v1/rooms/{room_id}/events?after={sequence}`: WSS с Authorization header; query содержит только cursor.

Лимиты: request body/frame 256 KiB, chat 16 KiB, до 128 TCP/TLS соединений (permit до handshake), 64 concurrent HTTP handlers и 64 WSS, 240 запросов/IP/минуту, TLS handshake timeout 5 секунд, handler timeout 20 секунд, WS write timeout 5 секунд, event pages по 32. Проекции передаются отдельно по HTTP; общий клиентский лимит ответа увеличен до 8 МиБ для ограниченных JPEG-копий Phase 2. Сервер не принимает proxy headers как source IP. Loopback — default; LAN bind только явным действием owner. Firewall автоматически не меняется. Это базовые лимиты для небольшой команды.

## Синхронизация

Host journal — durable источник. Snapshot читается на S; WSS `after=S` читает последовательные events из SQLite, затем продолжает проверять durable journal. Это намеренно простой bounded polling **на сервере** (250ms) вместо ненадёжного broadcast-only delivery: нет race snapshot→subscribe и потерь при crash-after-commit. Очистки журнала пока нет, после >current sequence — resync_required.

Events at-least-once, IDs и decimal sequence strings. Каждое сообщение WSS — отдельное событие, heartbeat или protocol error. Клиент получает события и перестраивает разрешённую projection snapshot до watermark ≥ event sequence; ACK отправляется только после успешного применения snapshot. Snapshot/projection/cursor не сохраняются независимо: после restart клиент берёт свежий snapshot. После обрыва — bounded exponential reconnect, статус disconnected/reconnecting, сохранение подтверждённого чата на host. Command retry использует прежний ID; offline commands не исполняются как будто подтверждены.

Presence отражает реальные активные WSS sessions и heartbeat timeout, не наличие membership. Несколько соединений одного member агрегируются. После host restart presence пустая до reconnect. ACK не подтверждает commit команды. Host не выполняет пользовательские scripts, не открывает arbitrary file paths renderer.

## Приёмка и ограничения

Тесты: реальные HTTPS/WSS с отдельными TLS root stores, неверное доверие/имя, invite replay/expiry, cross-room, Observer write denial, logout/revoke live socket, refresh rotation/reuse, invalid Origin/oversize/rate limits, snapshot/replay/dedup/reconnect, backup при WAL и restore. Desktop E2E: два реальных процесса с изолированными БД/keyring namespaces, реальный LAN-like connection через loopback TLS; не называть это проверкой двух компьютеров.

Для P1.6 отдельно требуется ручная демонстрация **двух физических компьютеров в LAN/VPN**, а также Linux/macOS platform builds до заявления полной кроссплатформенной готовности. Статус — «ожидает ручной приёмки».

Backup/restore: native CLI, SQLite VACUUM INTO и integrity check; destination новый файл. После restore все sessions/invitations отзываются, чтобы не восстановить старый доступ. Keyring private keys отдельно от БД. Произвольный backup path доступен только локальной административной CLI, не renderer/network peers.
