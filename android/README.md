# Станция Макс с Zigbee · YNDX-00053 (rev5)

Экспериментальный запуск рядом с Алисой на Android 9 ARM64. Нужен уже разрешённый Android shell. На заводской колонке без отладки пакет запустить нельзя. [Условия и порядок проверки на стенде](MAX-REV5.md).

В основе два адаптера из [PR #135 от zondaxxx](https://github.com/newfpv/YaJarvis/pull/135). `vqe-bridge` передаёт обработанный звук по 10 мс в `mic.sock`, а `mini1-pcm` запускает `aaudio-sink` для вывода ответа. Установщик Linux и режим без Алисы здесь не используются.

## Сборка из корня репозитория

Для сборки адаптеров укажи директорию Android NDK в `ANDROID_NDK_HOME` или путь к `aarch64-linux-android28-clang` в `NDK_CLANG`. Для воспроизводимой проверки на устройстве скачай [jarvisd-arm64 из v0.11.7](https://github.com/newfpv/YaJarvis/releases/tag/v0.11.7). Скрипт проверяет SHA-256 этого файла и создаёт новый каталог.

```sh
sh android/build.sh
sh android/pack-rev5.sh /path/to/jarvisd-arm64 ../max-preview
```

`build.sh` собирает и `android-pcm-arm64` — вывод звука для Станции 1 (Android 6, OpenSL ES), исходник `station/android-pcm.c` из [PR #138 от Xandir150](https://github.com/newfpv/YaJarvis/pull/138) и [PR #294 от Nicornru](https://github.com/newfpv/YaJarvis/pull/294). В `station-android-arm64.zip` он лежит под именем `android-pcm`, а на колонку установщик ставит его как `data/mini1-pcm`: по этому имени проигрыватель ищет ядро.

## Проверки на компьютере

Для проверки без колонки нужны Python 3 и компилятор C. Команды запускаются из корня репозитория. Тесты используют синтетические данные и локальные сокеты.

```sh
sh android/tests/audio.sh
cc -std=c11 -O2 -Wall -Wextra -Werror android/tests/vqe_frames.c -o /tmp/vqe-frames
/tmp/vqe-frames
python3 -I android/tests/rev5.py -v
python3 -I android/tests/bridge_loopback.py -v
```

Для проверки с собранным ядром укажи `JARVIS_TEST_CORE=jarvis/target/debug/jarvis` перед последней командой. Этот тест сверяет `mic` в `/healthz` до и после передачи звука.
