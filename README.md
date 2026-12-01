# Happ Relay

Happ Relay — утилита для Windows x64, которая управляет режимами Off, Proxy и Zapret из одного окна. В Proxy можно добавить свою подписку, выбрать сервер и посмотреть время подключения.

## Установка

1. Установите [Happ для Windows x64](https://github.com/Happ-proxy/happ-desktop/releases).
2. Скачайте и распакуйте готовый архив [Zapret для Windows](https://github.com/Flowseal/zapret-discord-youtube/releases). В папке должны быть `bin\winws.exe`, `lists` и файлы `general*.bat`.
3. В [GitHub Releases](https://github.com/vebryk/HappRelay/releases) скачайте файл `HappRelay-…-windows-x64.zip` из раздела **Assets**. Полностью распакуйте его и запустите `Install.cmd`. Архивы **Source code** предназначены для сборки из исходников.
4. Подтвердите найденные папки или укажите свои. Установщик выведет список совместимых профилей и запросит права администратора для регистрации служб. После установки откройте Happ Relay из области уведомлений Windows.

Happ и Zapret скачиваются отдельно. Happ Relay импортирует готовые профили Zapret. Совместимость с конкретной сетью можно проверить в настройках через «Тест».

## Нестандартные пути

Из папки с распакованным релизом выполните команду, подставив свои пути.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\Install.ps1 -Source 'C:\Tools\Zapret' -HappPath 'C:\Apps\Happ'
```

Для проверки добавьте `-Plan`. Этот режим покажет найденные программы и профили без изменений в системе.

## Сборка из исходников

На Windows x64 с Rust и инструментами сборки MSVC выполните:

```powershell
cargo build --release --locked
Copy-Item -LiteralPath .\target\release\happ-relay.exe -Destination .\HappRelay.exe -Force
```

После сборки запустите `Install.cmd` из этой папки.
