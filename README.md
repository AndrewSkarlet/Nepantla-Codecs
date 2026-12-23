# Nepantla Codecs

Decodificadores de audio en Rust puro: sin dependencias, sin C y sin `unsafe`. Nacieron para
[Nepantla](https://github.com/AndrewSkarlet/Nepantla), un reproductor de música para Android, y sirven para cualquier
programa.

*[Read this in English](README.en.md)*

| Formato | Qué decodifica | De dónde sale |
|---|---|---|
| AC-3 (Dolby Digital) | Todo, de mono a 5.1 | ETSI TS 102 366 |
| E-AC-3 (Dolby Digital Plus) | De mono a 7.1 y más, con acople, extensión espectral y transformada híbrida | ETSI TS 102 366, anexo E |

En camino: DTS y DTS-HD, Musepack, Speex y AMR.

## Usarla

```toml
[dependencies]
nepantla-codecs = { git = "https://github.com/AndrewSkarlet/Nepantla-Codecs" }
```

Un archivo suelto (`.ac3`, `.eac3`):

```rust
use nepantla_codecs::ac3::{AccessUnits, Decoder};

let datos = std::fs::read("cancion.ac3")?;
let mut decodificador = Decoder::new();
for unidad in AccessUnits::new(&datos) {
    let audio = decodificador.decode(unidad)?;
    // audio.samples(): f32 entrelazadas, en el orden de audio.channels()
}
```

Dentro de un contenedor (Matroska, MP4), cada paquete va tal cual a `decode`. Al saltar a otro sitio, `reset`.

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
- **Lo que falta.** El tratamiento del ruido antes de los golpes (E.2.7), que es una mejora opcional. Los objetos de Atmos
  no se decodifican: suena la mezcla de 5.1 o 7.1 que los acompaña.

## Cómo está hecha

- Escrita desde las normas públicas; los comentarios dicen de qué apartado sale cada cosa. No lleva código GPL ni LGPL.
- Comparada con ffmpeg, usado solo como programa aparte, y con una decodificación de Nero. Sin el ruido aleatorio que pide
  la norma, AC-3 coincide con ffmpeg entre 90 y 140 dB por debajo del audio. `tools/compare.py` hace esa comparación con
  tus archivos.
- El acople mejorado de E-AC-3, la inversión de fase del acople y los deltas de asignación de bits siguen la norma, pero no
  encontré ningún archivo que los use para comprobarlos.

```sh
cargo test
```

## Licencia

[MPL-2.0](LICENSE): puedes usarla en programas de cualquier licencia, también cerrados; los cambios a estos archivos se
publican con la misma licencia. La licencia es del código: no dice nada de las patentes que pueda haber en tu país.

Dolby, Dolby Digital y Dolby Digital Plus son marcas de Dolby Laboratories, que no tiene relación con este proyecto.
