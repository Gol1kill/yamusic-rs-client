<div align="center">

<img src="icons/app.svg" width="88" height="88" alt="">

# Яндекс Музыка RS

Неофициальный клиент Яндекс Музыки для **Windows** и **Android**, написанный на Rust.

[Скачать](../../releases/latest) · [Возможности](#возможности) · [Сборка](#сборка) · [Сообщить об ошибке](../../issues/new/choose) · [English](#english)

</div>

Проект не связан с Яндексом. Для входа нужен аккаунт Яндекса, для полных версий треков — подписка Плюс.

## Установка

Для Windows откройте [последний релиз](../../releases/latest), для Android — [релиз 1.1.12](../../releases/tag/v1.1.12). Выберите файл:

- **Windows 10/11 x64:** `yamusic-rs-setup-x64.exe` для установки или `yamusic-rs.exe` для запуска без установки.
- **Android 8+ ARM64:** `yamusic-rs-arm64-v8a.apk`. Для перехода с тестового APK может потребоваться удалить тестовую сборку; её локальные настройки не сохранятся.

Запустите приложение и подтвердите вход на странице Яндекс ID с помощью кода из приложения.

## Возможности

| Windows | Android |
| --- | --- |
| Полноэкранный плеер с очередью и синхронизированным текстом песен | Фоновое воспроизведение и управление со шторки и экрана блокировки |
| Мини-плеер, системный трей и медиаклавиши | Системная палитра Material You, тактильный отклик |
| Эквалайзер и опциональный статус в Discord | Плитка «Следующий трек» для быстрых настроек |

На обеих платформах есть «Моя волна», каталог, поиск и коллекция. В оформлении — светлый, тёмный и системный режимы, девять пресетов и свой цвет по HEX.

<details>
<summary>Показать смену темы в Android-клиенте</summary>

<img src="docs/android-theme.gif" width="360" alt="Настройки оформления Android: светлая и тёмная темы с пользовательским зелёным цветом, затем системные цвета Material You">

</details>

## Сборка

В CI используется Rust 1.100.0. Для Windows понадобятся MSVC Build Tools и Windows SDK:

```powershell
cargo build --locked --release
cargo test --locked --release
```

Для ARM64 Android (Android 8+) установите JDK 17, Android SDK 36, Build Tools и NDK r30:

```powershell
rustup target add aarch64-linux-android
./android/build.ps1 -Abi arm64-v8a
```

На Linux для сборки APK используется `tools/apk.sh`. Локальные APK с тестовой подписью не подходят для обновления релизной установки.

**Вход в Яндекс ID.** Для входа по коду задайте при сборке `YAMUSIC_OAUTH_CLIENT_ID` и `YAMUSIC_OAUTH_CLIENT_SECRET` от разрешённой регистрации OAuth с доступом к Яндекс Музыке. Значения попадут в бинарник: не используйте учётные данные, которые должны оставаться конфиденциальными. Без настройки интерфейс и тесты собираются, но вход по коду недоступен.

## Данные и безопасность

Windows защищает токены через DPAPI. На Android токен хранится в закрытом каталоге приложения без отдельного шифрования. Не прикладывайте токены, коды входа или полные логи к публичным отчётам. Для уязвимостей используйте [закрытый отчёт](SECURITY.md).

## Лицензия

Изменённая версия [SpolzerMod/yamusic-rs](https://github.com/SpolzerMod/yamusic-rs/tree/52d417e), Copyright © 2026 Spolzer и участники исходного проекта. Исходники распространяются под [GPL-3.0](LICENSE).

Значки интерфейса — [Google Material Icons](icons/material/README.md). Логотип Rust и производные значки — [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), Rust Foundation. Названия и товарные знаки Яндекса принадлежат их владельцам.

## English

Unofficial Yandex Music client for Windows and Android, built with Rust and Slint. It supports light, dark and system themes, nine accent presets, custom HEX colors and Material You on supported Android devices. Download the installer, portable Windows executable or Android APK from the [latest release](../../releases/latest).
