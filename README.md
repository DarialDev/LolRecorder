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

## Directo a la jugada

<img src="docs/eventos.webp" alt="Línea de tiempo con kills, muertes, asistencias y objetivos">

Kills, muertes, asistencias, dragones, barones y torres quedan marcados en la
línea de tiempo. Un clic en el ícono lleva al video unos segundos antes, justo
para ver cómo empezó la pelea. Los que pasan casi juntos se agrupan en un solo
ícono, que se abre al pasar el cursor.

## A gusto de cada uno

<img src="docs/ajustes.webp" width="720" alt="Pantalla de ajustes">

- Hasta 120 FPS, en la resolución del juego o en una menor para ahorrar espacio.
- Solo el sonido del juego, o también Discord y la música.
- Micrófono con volumen propio, para que la voz no quede tapada.
- Puede abrirse sola con League of Legends.
- Límite de espacio en disco: al llenarse, se borran las partidas más viejas.

## Liviana

El instalador pesa menos de 3 MB. El video lo procesa la tarjeta gráfica, así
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
para eso. No modifica el juego ni lee su memoria. De todas formas, no es un
programa oficial ni está aprobado por Riot.

**¿Cuánto ocupa una partida?**
Entre 4 y 8 GB cada 30 minutos a 1440p y 60 FPS. Bajar la resolución o el bitrate
lo reduce bastante.

**¿Cómo evito que se borre una partida?**
El límite de espacio viene apagado, así que por defecto no se borra ninguna. Con
el límite activado, alcanza con cambiarle el nombre al archivo del video.

**El video no se ve, ¿qué hago?**
Suele faltar un componente de Windows: *Extensiones de vídeo HEVC*, en Microsoft
Store.

**¿Sirve con NVIDIA o Intel?**
Debería, pero hasta ahora solo se probó con una AMD RX 6600. Si algo falla,
[contarlo aquí](https://github.com/DarialDev/LolRecorder/issues) ayuda a
arreglarlo.

**¿Se pueden cortar clips?**
Todavía no.

## Atajos

| Tecla | |
|---|---|
| `Espacio` | Reproducir o pausar |
| `J` `L` | Evento anterior o siguiente |
| `←` `→` | 5 segundos atrás o adelante |
| `↑` `↓` | Cambiar de partida |
| `F` | Pantalla completa |
| `M` | Silenciar |

---

LolRecorder es software libre, con licencia [GPL-3.0](LICENSE). El código está
explicado en [CONTRIBUTING.md](CONTRIBUTING.md) y los créditos de los íconos, en
[LICENSES.md](crates/app/icons/LICENSES.md).

No está afiliado a Riot Games. League of Legends es una marca de Riot Games, Inc.
