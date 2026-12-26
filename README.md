# Nepantla Codecs

Decodificadores de audio en Rust puro: sin dependencias, sin C y sin `unsafe`. Nacieron para
[Nepantla](https://github.com/AndrewSkarlet/Nepantla), un reproductor de música para Android, y sirven para cualquier
programa.

Es una primera versión, la 0.1.0, y su interfaz puede cambiar. Nepantla ya la usa.

*[Read this in English](README.en.md)*

| Formato | Qué decodifica | De dónde sale |
|---|---|---|
| AC-3 (Dolby Digital) | Todo, de mono a 5.1 | ETSI TS 102 366 |
| E-AC-3 (Dolby Digital Plus) | De mono a 7.1 y más, con acople, extensión espectral y transformada híbrida | ETSI TS 102 366, anexo E |
| DTS | El núcleo, de mono a 5.1, con saltos y la duración exacta, también dentro de un WAV | ETSI TS 102 114 |
| DTS-HD Master Audio | Sin pérdida, idéntico al original hasta 96 kHz, si no lleva núcleo DTS. Con núcleo, casi | ETSI TS 102 114, apartados 7 y 8 |
| ADPCM | El de la IMA y el de Microsoft, en WAV, con saltos exactos | Microsoft, *Multimedia Data Standards Update* |
| Musepack | Las versiones 7 y 8, con saltos y con la duración exacta | Pasado a Rust desde libmpcdec (BSD) |
| AMR | De banda estrecha (`.amr`, 8 kHz) y ancha (`.awb`, 16 kHz), también dentro de un 3GP o MP4, con saltos y la duración exacta | Pasado a Rust desde opencore-amr (Apache 2.0) |
| Speex | Todos sus modos, de 8 a 32 kHz y más, mono y estéreo, con saltos y la duración exacta | Pasado a Rust desde libspeex (BSD) |

Y lo que hace falta de algunos contenedores y formatos que ya decodifican otros:

| Módulo | Para qué |
|---|---|
| `aac` | Saber si un AAC es en realidad HE-AAC, que muchos archivos no lo dicen |
| `matroska` | Las pistas y los paquetes de un MKA, MKV o WebM, con saltos exactos, con índice o sin él, y también cortado. También su título, sus etiquetas y su carátula |
| `mp4` | Lo que el codificador agregó al principio y al final de un M4A (su lista de edición), para que no haya cortes entre canciones |
| `mpeg` | Las tramas de un MP1, MP2 o MP3 y lo que dura de verdad, aunque no lo diga (VBR sin `Xing`) o lo diga mal (varios archivos pegados), y dónde empieza cada uno si cambian de formato |
| `flac` | Las tramas de FLAC, de 4 a 32 bits, en enteros. También las de 32 bits con los canales juntos, que piden 33 |
| `ogg` | Dónde termina la última página entera de un Ogg cortado, y dónde empieza cada canción si hay varias pegadas |
| `pcm` | Dónde están las muestras de un AIFF, un CAF o un RF64 (el WAV de más de 4 GB), también si está cortado |
| `sacd` | La imagen de un Super Audio CD (`.iso`): el disco, sus áreas, las pistas con sus títulos, y las tramas de su audio con saltos exactos. No decodifica DST: eso va en `dst` |
| `dst` | DST, la compresión sin pérdida del Super Audio CD: de una trama salen sus bits de DSD, no `f32`. Faltan los segmentos y las tablas de una sola entrada |

## Usarla

```toml
[dependencies]
nepantla-codecs = { git = "https://github.com/AndrewSkarlet/Nepantla-Codecs" }
```

Un archivo (con `ac3::Reader`, `adpcm::Reader`, `amr::Reader`, `dts::Reader`, `musepack::Reader` o `speex::Reader`):

```rust
let mut lector = nepantla_codecs::ac3::Reader::open(std::fs::File::open("cancion.ac3")?)?;
lector.seek(48_000)?;
while let Some(audio) = lector.next_frame()? {
    // audio.samples(): f32 entrelazadas, en el orden de audio.channels()
}
```

Dentro de un contenedor (Matroska, MP4), cada paquete va tal cual a `Decoder::decode`. Al saltar a otro sitio, `reset`.

Para escuchar un archivo convertido a WAV:

```sh
cargo run --release --example decode -- cancion.ac3 cancion.wav
```

Para saber si un Super Audio CD se decodifica entero, o guardar una parte como `.dff` (aquí, 30 segundos desde el 60):

```sh
cargo run --release --example sacd -- disco.iso
cargo run --release --example sacd -- disco.iso parte.dff 60 30
```

## Lo que conviene saber

- **Rango dinámico.** Los archivos pueden traer una compresión que baja lo fuerte y sube lo suave. Se aplica, porque es
  lo que pide la norma. Para oír la mezcla original:

  ```rust
  Decoder::with_options(Options { dynamic_range_control: 0.0, ..Default::default() })
  ```

- **Nivel de los diálogos.** `FrameHeader::dialogue_level` lo dice, pero no se aplica.
- **Canales.** Salen todos, sin mezclar a estéreo, en el orden de un WAV. Si un `.ac3` los cambia a la mitad, como lo grabado de la
  televisión, `ac3::Reader` da siempre los mismos: los de la parte que más tiene.
- **Datos dañados.** Una trama con la suma mal da error y la siguiente sigue. Ningún archivo debe provocar un `panic`: si
  pasa, es un fallo.
- **Lo que falta en AC-3.** El tratamiento del ruido antes de los golpes (E.2.7), que es una mejora opcional. Los objetos de Atmos
  no se decodifican: suena la mezcla de 5.1 o 7.1 que los acompaña.

### DTS

- **Las dos tablas de D.10.** La norma las describe y no las publica «por su tamaño»: la de los coeficientes de predicción y la
  de los vectores de las frecuencias altas. Casi todos los archivos hechos con codificadores de DTS las usan. Las de esta
  biblioteca están **medidas**: `tools/measure_dts.py` escribe archivos DTS con cada entrada, los pasa por ffmpeg como programa
  aparte y saca los números de las muestras que devuelve, sin mirar su código. Salen enteros, iguales en tres bandas
  distintas, y coincide el único que la norma da. Tarda unos segundos: puedes repetirlo.
- **DTS-HD Master Audio.** `AudioBuffer::lossless_bits` dice si las muestras son exactamente las originales. Lo son cuando no
  hay núcleo. Cuando lo hay, la parte sin pérdida es la diferencia con *ese* núcleo calculado en enteros de una forma que la
  norma no explica: queda a unos 126 dB por debajo del máximo (68 dB en el LFE, que además usa un filtro que no está en la norma).
- **Cuando suena solo el núcleo.** Con DTS-ES, DTS 96/24, DTS-HD High Resolution y Master Audio a más frecuencia que su
  núcleo. DTS Express no lleva núcleo y no se decodifica. De 192 kHz se da la mitad, 96 kHz, como permite la norma.
- **En un WAV o un CD** el DTS va con los bytes al revés o en palabras de 14 bits, y quien no lo reconoce lo toca como ruido.
  `dts::is_dts` lo reconoce, también tras un silencio, y `dts::Reader` lo lee. `Packing` lo pone en orden para quien tenga los
  datos por su cuenta.
- **Los saltos** dan lo mismo que sin saltar, salvo el redondeo: decodifica antes un tercio de segundo, porque la predicción
  sigue de lo que ella misma predijo.

### Super Audio CD

- **De dónde sale.** No hay una norma pública de cómo se escriben estos discos. `sacd` se dedujo mirando los datos de dos: uno
  con todo en DST, y otro muy corto con el estéreo sin comprimir. Lo que esos dos no tenían, no se sabe: dímelo si un disco tuyo no abre.
- **DST.** Muchos discos vienen comprimidos así, sobre todo los que además traen multicanal. `Area::coding` lo dice, y las tramas se dan tal cual.
  `dst::Decoder` las decodifica si no tienen segmentos ni tablas de una sola entrada; las demás dan `Error::Unsupported`. En 85 tramas
  de dos archivos, de 2 y 5 canales, sale lo mismo que en ffmpeg, y un disco comercial, en estéreo y en 5.1, se decodifica entero.
- **Bloques.** De 2048 bytes, o de 2064, según el programa que hizo la copia.
- **Textos.** Se leen los de Europa occidental. Los demás (japonés, chino, coreano) se dan como vienen en `Text::bytes`, con el número que les pone el disco.
- **Pistas virtuales.** El disco entero es un solo flujo: `Track::start` y `Track::frames` dicen dónde va cada una, en 1/75 de segundo.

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
- El núcleo de DTS coincide con ffmpeg entre 100 y 126 dB por debajo del audio en los archivos de prueba. En los reales
  queda a unos 135 dB por debajo del máximo.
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
