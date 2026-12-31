# Código

Hacen falta [Rust](https://rustup.rs) y las herramientas de C++ de Visual Studio.

```powershell
git clone https://github.com/DarialDev/LolRecorder.git
cd LolRecorder
cargo build --release
.\target\release\LolRecorder.exe
```

| Carpeta | |
|---|---|
| `crates/engine` | Captura, encoder, audio y MP4 |
| `crates/app` | La app |
| `crates/cli` | Grabador de consola para probar el motor: `lolrec.exe --help` |
| `installer` | `build.ps1` genera el instalador con [Inno Setup 6](https://jrsoftware.org/isinfo.php) |

`cargo test --workspace` corre las pruebas.

Para probar la app sin abrir el juego: `LOLREC_GAME` indica qué otro programa
grabar y `LOLREC_VIDEOS`, dónde guardar. `LOLREC_CLIENT` reemplaza al cliente
y `LOLREC_LOCKFILE`, al archivo con el que se conecta a él.

`CHANGELOG.md` se muestra en la app y en cada release: puntos cortos, uno por línea.

## Problemas conocidos

- Si cambia la resolución en medio de la partida, la imagen se estira.
