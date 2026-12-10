# play

Reproductor de música para el terminal, escrito en Rust con [ratatui](https://ratatui.rs).

- Biblioteca local en SQLite con escaneo incremental y **vigilancia de carpetas**: lo que copias,
  mueves o borras aparece en la biblioteca al momento.
- Búsqueda difusa y por campos: `artist:queen album:"a night" year:1975..1980 -genre:pop`.
- Cola con aleatorio y repetición, playlists (importa y exporta M3U8) y reordenación con el
  ratón.
- Visualizador de espectro, carátulas (Sixel, Kitty, iTerm2 o bloques) y temas.
- Teclado configurable y uso completo con el ratón.
- **Teclas multimedia** y panel de medios del sistema (Windows SMTC, MPRIS en Linux).
- Cambio de la **salida de audio** en caliente.
- Plugins como procesos externos (JSON-RPC por stdio). Incluye **YouTube** (`yt-dlp` +
  `ffmpeg`): búsqueda, playlists, streaming y descargas con metadatos y carátula.
- Formatos: FLAC, MP3, AAC/M4A, Ogg Vorbis, Opus, WebM/Matroska, WAV y AIFF.

## Instalación

Con los paquetes de la versión (generados con `dist build`): descomprime
`play-tui-<plataforma>.zip` (Windows) o `.tar.xz` (Linux, macOS) en una carpeta del `PATH`. Para
YouTube, descomprime también `play-yt-<plataforma>` en la **misma carpeta**. `play` lleva
incrustado el manifiesto del plugin y lo activa si encuentra `play-yt` a su lado. Además busca
plugins en la carpeta `plugins/` que tenga junto al ejecutable.

Desde el código:

```sh
cargo install --path crates/play-tui    # binario `play`
cargo install --path plugins/play-yt    # plugin de YouTube (opcional)
```

Para el plugin de YouTube hacen falta [yt-dlp](https://github.com/yt-dlp/yt-dlp) y
[ffmpeg](https://ffmpeg.org) en el `PATH` (o sus rutas en el `[config]` de su `plugin.toml`).

## Primeros pasos

```sh
play                  # abre la interfaz (escanea music_dirs al arrancar)
play scan ~/Música    # escanea una carpeta sin abrir la interfaz
play search artist:queen bohemian --play
play devices          # salidas de audio (* = la predeterminada)
play keys             # atajos de teclado actuales, en formato keymap.toml
play plugins          # plugins encontrados y su estado
play --file canción.flac --device "Auriculares"
```

Dentro de la interfaz, `?` muestra todos los atajos y `:` abre la paleta de comandos (`device`,
`theme`, `playlist-new`, `download`…).

## Configuración

Las rutas dependen del sistema (en Windows, `%APPDATA%\play\config` y
`%LOCALAPPDATA%\play\data`). `play plugins` muestra dónde busca.

### `config.toml`

Se crea con los valores por defecto la primera vez que se abre la interfaz:

```toml
music_dirs = ["C:\\Users\\yo\\Music"]
scan_on_start = true
watch = true                  # vigilar music_dirs y actualizar la biblioteca al momento
theme = "default"             # default, tokyo-night, gruvbox, catppuccin o <config>/themes/<nombre>.toml
visualizer = "bars"           # bars, mirror, wave u off
covers = "auto"               # auto, sixel, kitty, iterm2, halfblocks u off
media_keys = true             # teclas multimedia y panel de medios del sistema
# audio_device = "Auriculares"  # nombre o parte del nombre (play devices); sin él, la predeterminada
download_format = "opus"      # opus, m4a, mp3, flac o best
download_concurrency = 2
# download_dir = "…"          # por defecto, <primera carpeta de música>/YouTube
plugin_dirs = []
disabled_plugins = []
```

### `keymap.toml`

Cambia las teclas del modo normal. `play keys > keymap.toml` da una plantilla completa con
todas las acciones.

```toml
[keys]                  # acción = tecla o lista de teclas; sustituye a las de por defecto
next = ["n", "ctrl+right"]
prev = ["p", "ctrl+left"]
quit = []               # desactivar (Ctrl+C siempre sale)

[commands]              # tecla = comando de la paleta
"ctrl+t" = "theme gruvbox"
"f2" = "device predeterminada"
```

Teclas: letras y símbolos, `space`, `enter`, `esc`, `tab`, `shift+tab`, `backspace`, `delete`,
`home`, `end`, `pgup`, `pgdn`, `up`, `down`, `left`, `right` y `f1`…`f24`, con `ctrl+`, `alt+` o
`shift+`. Si una tecla se asigna a otra acción, deja de valer para la anterior. Los errores
del fichero se avisan al arrancar y no impiden usar el resto.

## Plugins

Un plugin es un ejecutable cualquiera con un `plugin.toml` en
`<carpeta de plugins>/<nombre>/plugin.toml`:

```toml
name = "youtube"
command = "play-yt"     # en la carpeta del plugin, junto a `play` o en el PATH
capabilities = ["search", "browse", "resolve", "download"]
```

Se comunica por stdin/stdout con JSON-RPC 2.0, un mensaje por línea. `play` le llama con
`initialize`, `search`, `browse`, `resolve`, `download`, `cancel` y `shutdown`. El plugin le
manda notificaciones de `progress` y `log`. Su stderr va al log de `play`. Si se cae, se
reinicia solo.

En Rust, `play-plugin-sdk` lo reduce a implementar un trait. `plugins/play-echo` es un ejemplo
mínimo que sirve de plantilla.

## Desarrollo

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace -- --ignored   # necesitan dispositivo de audio, red o yt-dlp
```

Los logs van a `<data>/logs/play.log`. El nivel se controla con `PLAY_LOG`, por ejemplo
`PLAY_LOG=debug`.

Paquetes de distribución con [cargo-dist](https://github.com/axodotdev/cargo-dist):
`dist build --artifacts=local` los deja en `target/distrib/`.

## Licencia

MIT. Consulta [LICENSE](LICENSE).
