<div align="center">

<img src="crates/app/icons/app.svg" width="96" alt="">

# LolRecorder

Graba tus partidas de League of Legends y encuentra cada jugada en segundos.

**[Descargar para Windows](https://github.com/DarialDev/LolRecorder/releases/latest/download/LolRecorder-Setup.exe)**

Gratis, sin cuenta y sin anuncios.

<img src="docs/partida.webp" alt="Una partida abierta en LolRecorder, con sus eventos en la línea de tiempo">

</div>

## Se graba sola

Empieza la partida y empieza la grabación. Termina la partida y el video ya está
en la lista, con el campeón, el KDA y los eventos. No hay que acordarse de apretar
nada.

En los ajustes se elige qué queda: la partida completa, la partida y un clip de
cada jugada, o solo los clips. También qué jugadas cuentan, desde cuántos
asesinatos seguidos (uno, doble, triple...) y qué tipos de partida se graban.

## Directo a la jugada

<img src="docs/eventos.webp" alt="Línea de tiempo con kills, muertes, asistencias y objetivos">

Kills, muertes, asistencias, dragones, barones y torres quedan marcados en la
línea de tiempo. Un clic en el ícono lleva al video unos segundos antes, justo
para ver cómo empezó la pelea. Los que pasan casi juntos se agrupan en un solo
ícono, que se abre al pasar el cursor.

## Clips

Con una partida abierta, `C` o las tijeras eligen un trozo en la línea de tiempo.
El clip se guarda al instante y con la misma calidad.

También se puede sin salir del juego: `F8` guarda los últimos 30 segundos y `F7`
deja un marcador para encontrar el momento después. Las teclas y la duración se
cambian en los ajustes.

El menú `···` de un clip tiene más opciones:

- **Copiar para Discord** hace una copia de menos de 20 MB, lista para pegar en
  el chat.
- **Exportar en vertical** recorta el centro de la imagen, para TikTok o Shorts.

Y el de una partida puede unir todas sus jugadas en un solo video.

## La partida en números

Junto al video se puede abrir un panel con CS, visión, participación, runas y el
marcador de los diez jugadores. Los gráficos comparan tu CS con el de tu rival, y
el oro y la experiencia de los dos equipos. Un clic en un objeto o en un gráfico
lleva a ese momento.

El buscador encuentra partidas por campeón, rival, rol, cola, resultado o nombre.

## A gusto de cada uno

<img src="docs/ajustes.webp" width="720" alt="Pantalla de ajustes">

- Hasta 120 FPS, en la resolución del juego o en una menor para ahorrar espacio.
- Solo el sonido del juego, el juego y hasta tres programas como Discord, o todo
  Windows.
- Micrófono con volumen propio y reducción de ruido.
- Cada sonido en su propia pista, para editar el video después.
- Puede abrirse sola con League of Legends.
- Límite de espacio o de días: las partidas más viejas se borran, menos las
  favoritas.

## Liviana

El instalador pesa menos de 4 MB. El video lo procesa la tarjeta gráfica, así
que al procesador casi no le toca trabajo mientras se juega.

Las partidas se guardan en la carpeta `Videos\LolRecorder` y no se suben a
ningún lado.

## Instalación

1. Descargar
   [LolRecorder-Setup.exe](https://github.com/DarialDev/LolRecorder/releases/latest/download/LolRecorder-Setup.exe)
   y abrirlo.
2. Si Windows muestra un aviso azul, elegir **Más información** y después
   **Ejecutar de todas formas**. Aparece porque el instalador todavía no tiene
   una firma digital.
3. Jugar. Al cerrar la ventana, la app sigue en los íconos ocultos.

Cuando hay una versión nueva, la app avisa y se actualiza con un clic.

Funciona en Windows 11 con una tarjeta gráfica que grabe en HEVC, como casi
todas las de los últimos años.

## Preguntas frecuentes

**¿Me pueden banear por usarla?**
La app graba la ventana del juego y lee los eventos de la
[API que Riot ofrece](https://developer.riotgames.com/docs/lol#game-client-api)
para eso. También le pide el tipo de partida y los resultados al cliente de League
of Legends que está abierto en la misma PC. No modifica el juego ni lee su memoria. De todas
formas, no es un programa oficial ni está aprobado por Riot.

**¿Cuánto ocupa una partida?**
Entre 4 y 8 GB cada 30 minutos a 1440p y 60 FPS. Bajar la resolución o el bitrate
lo reduce bastante.

**¿Cómo evito que se borre una partida?**
Por defecto no se borra ninguna. Con el límite de espacio o de días activado, las
que marques como favoritas se quedan.

**¿La app se conecta a internet?**
Solo para buscar versiones nuevas y para bajar los íconos de campeones, objetos y
hechizos, que publica Riot. Los videos y los datos de tus partidas no salen de la
PC.

**El video no se ve, ¿qué hago?**
Suele faltar un componente de Windows: *Extensiones de vídeo HEVC*, en Microsoft
Store.

**¿Sirve con NVIDIA o Intel?**
Debería, pero hasta ahora solo se probó con una AMD RX 6600. Si algo falla,
[contarlo aquí](https://github.com/DarialDev/LolRecorder/issues) ayuda a
arreglarlo.

**¿Dónde quedan los clips?**
En `Videos\LolRecorder\Clips`, y las copias para compartir en
`Videos\LolRecorder\Compartir`. No cuentan para el límite de espacio ni se borran
solos.

**¿Por qué el clip empieza un poco antes?**
Para no perder calidad, un clip solo puede empezar en ciertos puntos del video,
que aparecen cada 2 segundos.

## Atajos

| Tecla | |
|---|---|
| `Espacio` | Reproducir o pausar |
| `J` `L` | Evento anterior o siguiente |
| `←` `→` | 5 segundos atrás o adelante |
| `↑` `↓` | Cambiar de partida |
| `,` `.` | Cuadro anterior o siguiente |
| `F` | Pantalla completa |
| `M` | Silenciar |
| `C` | Cortar un clip |
| `I` `O` | Inicio o final del clip en el momento actual |
| `Enter` `Esc` | Guardar o descartar el clip |
| `Ctrl` + `F` | Buscar |
| `Supr` | Borrar |

Durante la partida:

| Tecla | |
|---|---|
| `F7` | Marcar el momento |
| `F8` | Guardar los últimos 30 segundos |

---

LolRecorder es software libre, con licencia [GPL-3.0](LICENSE). El código está
explicado en [CONTRIBUTING.md](CONTRIBUTING.md) y los créditos de los íconos, en
[LICENSES.md](crates/app/icons/LICENSES.md).

No está afiliado a Riot Games. League of Legends es una marca de Riot Games, Inc.
