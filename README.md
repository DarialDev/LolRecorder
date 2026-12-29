# LolRecorder

Grabador de partidas de League of Legends para Windows, ligero y escrito
completamente en Rust. Detecta la partida, la graba y marca en la línea de
tiempo lo que pasó: kills, muertes, asistencias, objetivos y torres.

Todo queda en tu disco: sin cuenta, sin nube y sin suscripción.

> **Estado:** en desarrollo. Por ahora solo se probó en una PC con Windows 11 y
> una placa AMD (RX 6600). Falta probarlo con NVIDIA e Intel.

## Qué hace

- **Graba solo.** Empieza al abrirse la partida y termina cuando se cierra.
- **Marca los eventos.** Los que están muy juntos se agrupan y se despliegan al
  pasar el cursor. Un clic lleva al video 5 segundos antes.
- **Captura y codifica en la placa de video**, para cargar poco el procesador.
- **Graba el sonido que elijas:** solo el juego o todo Windows, con o sin
  micrófono, y con control de volumen para tu voz.
- **Se adapta a tu equipo:** resolución original, 1440p, 1080p o 720p; 30, 60 o
  120 fps; calidad constante o bitrate fijo de 5 a 80 Mbps.
- **Resiste cierres inesperados.** Si la grabación se corta, lo ya grabado se
  puede reproducir.
- **Interfaz nativa**, dibujada con Direct2D. No usa Electron ni WebView2.

## Instalación

Todavía no hay un instalador, así que hay que compilarlo. Hace falta:

- Windows 11
- [Rust](https://rustup.rs) estable y las herramientas de C++ de Visual Studio
- Una placa de video con codificación HEVC por hardware
- Las *Extensiones de vídeo HEVC* de Microsoft Store, si Windows no reproduce
  videos HEVC

```powershell
git clone https://github.com/DarialDev/LolRecorder.git
cd LolRecorder
cargo build --release
.\target\release\LolRecorder.exe
```

## Uso

Dejá la app abierta y jugá. Las partidas se guardan en `Videos\LolRecorder` y,
al terminar, aparecen en la lista. Los ajustes están en el engranaje y valen
desde la próxima partida.

Con la configuración inicial, una partida de 30 minutos a 1440p y 60 fps ocupó
entre 4 y 8 GB en las pruebas, según la acción.

Si tenés grabaciones de Ascent en `Videos\Ascent`, también aparecen en la lista.

| Tecla | Acción |
|---|---|
| `Espacio` o `K` | Reproducir o pausar |
| `←` `→` | Retroceder o avanzar 5 segundos |
| `J` `L` | Evento anterior o siguiente |
| `↑` `↓` | Cambiar de partida |
| `F` o `F11` | Pantalla completa |
| `M` | Silenciar |

### Desde la terminal

`lolrec.exe` graba sin interfaz, útil para probar el motor:

```powershell
.\target\release\lolrec.exe --wait -o partida.mp4
.\target\release\lolrec.exe --help
```

## Limitaciones

- Si cambiás la resolución durante la partida, la imagen se estira.
- El micrófono se mezcla con el sonido de la partida, no va en una pista aparte.
- Los eventos se toman mientras jugás: las grabaciones hechas con otros
  programas no tienen marcas.
- Todavía no se pueden recortar clips.

## Cómo está organizado

| Carpeta | Contenido |
|---|---|
| `crates/engine` | Captura, codificación, audio y archivo MP4 |
| `crates/app` | La aplicación: grabación automática, biblioteca, reproductor y ajustes |
| `crates/cli` | El grabador para la terminal |

Los eventos salen de la
[Live Client Data API](https://developer.riotgames.com/docs/lol#game-client-api)
de Riot, que el juego ofrece en tu propia PC. LolRecorder no lee ni modifica la
memoria del juego.

Para correr las pruebas: `cargo test --workspace`.

## Licencia

[GPL-3.0 o posterior](LICENSE). Los íconos de eventos son de Material Design
Icons y Font Awesome; los créditos están en
[`crates/app/icons/LICENSES.md`](crates/app/icons/LICENSES.md).

LolRecorder es un proyecto independiente: no está afiliado a Riot Games ni
cuenta con su respaldo. League of Legends es una marca de Riot Games, Inc.
