# Nepantla Codecs

Decodificadores de audio en Rust puro: sin dependencias, sin C y sin `unsafe`. Nacieron para
[Nepantla](https://github.com/AndrewSkarlet/Nepantla), un reproductor de música para Android, y sirven para cualquier
programa.

*[Read this in English](README.en.md)*

| Formato | Qué decodifica | De dónde sale |
|---|---|---|
| AC-3 (Dolby Digital) | Todo, de mono a 5.1 | ETSI TS 102 366 |
| E-AC-3 (Dolby Digital Plus) | De mono a 7.1 y más, con acople, extensión espectral y transformada híbrida | ETSI TS 102 366, anexo E |
| DTS | El núcleo, de mono a 5.1. **A casi todos los archivos reales les falta una tabla**: ver abajo | ETSI TS 102 114 |
| DTS-HD Master Audio | Sin pérdida, idéntico al original hasta 96 kHz, si no lleva núcleo DTS. Con núcleo, casi | ETSI TS 102 114, apartados 7 y 8 |
| ADPCM | El de la IMA y el de Microsoft, en WAV, con saltos exactos | Microsoft, *Multimedia Data Standards Update* |
| Musepack | Las versiones 7 y 8, con saltos y con la duración exacta | Pasado a Rust desde libmpcdec (BSD) |
| AMR | De banda estrecha (`.amr`, 8 kHz) y ancha (`.awb`, 16 kHz), con saltos y la duración exacta | Pasado a Rust desde opencore-amr (Apache 2.0) |
| Speex | Todos sus modos, de 8 a 32 kHz y más, mono y estéreo, con saltos y la duración exacta | Pasado a Rust desde libspeex (BSD) |

Y lo que hace falta de algunos contenedores y formatos que ya decodifican otros:

| Módulo | Para qué |
|---|---|
| `aac` | Saber si un AAC es en realidad HE-AAC, que muchos archivos no lo dicen |
| `matroska` | Las pistas y los paquetes de un MKA, MKV o WebM, con saltos exactos, con índice o sin él, y también cortado |
| `mp4` | Lo que el codificador agregó al principio y al final de un M4A (su lista de edición), para que no haya cortes entre canciones |
| `mpeg` | Las tramas de un MP1, MP2 o MP3 y lo que dura de verdad, aunque no lo diga (VBR sin `Xing`) |
| `ogg` | Dónde termina la última página entera de un Ogg cortado |
| `pcm` | Dónde están las muestras de un AIFF o un CAF, también si está cortado |

## Usarla

```toml
[dependencies]
nepantla-codecs = { git = "https://github.com/AndrewSkarlet/Nepantla-Codecs" }
```

Un archivo (con `ac3::Reader`, `adpcm::Reader`, `amr::Reader`, `musepack::Reader` o `speex::Reader`):

```rust
let mut lector = nepantla_codecs::ac3::Reader::open(std::fs::File::open("cancion.ac3")?)?;
lector.seek(48_000)?;
while let Some(audio) = lector.next_frame()? {
    // audio.samples(): f32 entrelazadas, en el orden de audio.channels()
}
```

Dentro de un contenedor (Matroska, MP4), cada paquete va tal cual a `Decoder::decode`. Al saltar a otro sitio, `reset`. Un `.dts`
suelto se abre así también, buscando sus tramas con `dts::Frames`:

```rust
use nepantla_codecs::dts::{Decoder, Frames};

let datos = std::fs::read("cancion.dts")?;
let mut decodificador = Decoder::new();
for trama in Frames::new(&datos) {
    let audio = decodificador.decode(trama)?;
}
```

Para escuchar un archivo convertido a WAV:

```sh
cargo run --release --example decode -- cancion.ac3 cancion.wav
```

## Lo que conviene saber

- **Rango dinámico.** Los archivos pueden traer una compresión que baja lo fuerte y sube lo suave. Se aplica, porque es
  lo que pide la norma. Para oír la mezcla original:

  ```rust
  Decoder::with_options(Options { dynamic_range_control: 0.0, ..Default::default() })
  ```

- **Nivel de los diálogos.** `FrameHeader::dialogue_level` lo dice, pero no se aplica.
- **Canales.** Salen todos, sin mezclar a estéreo, en el orden de un WAV.
- **Datos dañados.** Una trama con la suma mal da error y la siguiente sigue. Ningún archivo debe provocar un `panic`: si
  pasa, es un fallo.
- **Lo que falta en AC-3.** El tratamiento del ruido antes de los golpes (E.2.7), que es una mejora opcional. Los objetos de Atmos
  no se decodifican: suena la mezcla de 5.1 o 7.1 que los acompaña.

### DTS

- **La tabla que falta.** La norma describe dos tablas y no las publica «por su tamaño» (D.10): la de los coeficientes de
  predicción y la de los vectores de las frecuencias altas. De 21 archivos con núcleo hechos con codificadores de DTS,
  **los 21** usan la primera. Sin ella, esas tramas dan `Error::Unsupported`. Esta biblioteca no las trae, porque no encontré una fuente cuyo
  origen esté claro; quien las tenga se las da al decodificador con `set_codebooks`. Los archivos de codificadores libres, como
  el de ffmpeg, normalmente no las necesitan.
- **DTS-HD Master Audio.** `AudioBuffer::lossless_bits` dice si las muestras son exactamente las originales. Lo son cuando no
  hay núcleo. Cuando lo hay, la parte sin pérdida es la diferencia con *ese* núcleo calculado en enteros de una forma que la
  norma no explica: queda a unos 126 dB por debajo del máximo (68 dB en el LFE, que además usa un filtro que no está en la norma).
- **Cuando suena solo el núcleo.** Con DTS-ES, DTS 96/24, DTS-HD High Resolution y Master Audio a más frecuencia que su
  núcleo. DTS Express no lleva núcleo y no se decodifica. De 192 kHz se da la mitad, 96 kHz, como permite la norma.
- **En un WAV o un CD** el DTS va con los bytes al revés o en palabras de 14 bits: `Packing` lo reconoce y lo pone en orden.

## Cómo está hecha

- AC-3 y DTS están escritos desde las normas públicas; los comentarios dicen de qué apartado sale cada cosa. Lo pasado a Rust
  desde otras bibliotecas viene solo de las que tienen licencias permisivas. No lleva código GPL ni LGPL.
- Musepack da las mismas muestras que libmpcdec: en 14 archivos, la diferencia mayor es de 6·10⁻⁷, el redondeo de los `f32`.
- Speex coincide con libspeex a unos 95 dB o más por debajo del audio en todos los modos. No tiene lo que esa biblioteca usa
  en las llamadas para disimular los paquetes perdidos.
- AMR da exactamente las mismas muestras que opencore-amr (sin borrar los bits más bajos, como hace esa biblioteca al
  final), también en las pausas y con tramas dañadas. Se aparta de ella donde se equivoca: en banda ancha, tras una trama
  perdida enmudece en vez de seguir como pide la norma (3GPP TS 26.191), y algún número se desborda al redondear.
- Comparada con ffmpeg, usado solo como programa aparte, y con una decodificación de Nero. Sin el ruido aleatorio que pide
  la norma, AC-3 coincide con ffmpeg entre 90 y 140 dB por debajo del audio. `tools/compare.py` hace esa comparación con
  tus archivos.
- El núcleo de DTS coincide con ffmpeg entre 100 y 126 dB por debajo del audio en los archivos de prueba. Con las tablas de D.10
  puestas solo para comprobarlo, en los reales queda a unos 135 dB por debajo del máximo.
- El acople mejorado de E-AC-3, la inversión de fase del acople y los deltas de asignación de bits siguen la norma, pero no
  encontré ningún archivo que los use para comprobarlos.

```sh
cargo test
```

## Licencia

[MPL-2.0](LICENSE): puedes usarla en programas de cualquier licencia, también cerrados; los cambios a estos archivos se
publican con la misma licencia. Lo pasado desde otras bibliotecas conserva la suya, y sus avisos van con los programas que lo
usan: están en [LICENSES](LICENSES/README.md). Con `default-features = false` eliges solo los formatos que quieras. La licencia es del código: no dice nada de las patentes que pueda haber en tu país.

Dolby, Dolby Digital y Dolby Digital Plus son marcas de Dolby Laboratories. DTS y DTS-HD Master Audio son marcas de DTS, Inc.
Ninguna de las dos tiene relación con este proyecto.
