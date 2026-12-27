# Nepantla Codecs: guía para trabajar aquí

Decodificadores de audio en Rust puro, hechos para [Nepantla](https://github.com/AndrewSkarlet/Nepantla) y para quien los
quiera usar. Este archivo dice las reglas, cómo se prueba, qué falta, qué falló y qué se propone. Lo que ve quien usa la
librería está en `README.md` y `README.en.md`.

Estado al 25 de diciembre de 2026. Nepantla 0.31.0 usa `c4b442d`, y la 0.33.0, `928d1af`. **Al terminar algo, actualiza aquí su fila**: un pendiente resuelto se
borra, y un fallo que enseñe algo se anota.

## Reglas

**De quién es cada decisión**
- Sin merge ni PR si no se piden. El trabajo está en `adrcldev/happy-hawking-7igos8`; Andrew pidió su PR a `main` el 24 de diciembre de 2026.
- **Nepantla fija un commit de aquí por su hash.** No se reescribe el historial, y un PR se une con «merge commit», no con «squash»: si ese
  commit se pierde, Nepantla no compila.
- No se reporta ni se envía nada a Symphonia ni a otros proyectos. El resumen de observaciones está en Nepantla, en
  `docs/Observaciones-Symphonia.md`, y no se ha enviado.
- El repositorio es público: ni datos personales, ni rutas de una máquina, ni archivos de música ajenos.

**Código limpio**
- Nada de GPL ni LGPL, ni copiado ni adaptado. FFmpeg se usa **solo como programa aparte**, para comparar.
- Lo propio se escribe desde la norma, y el comentario dice de qué apartado sale.
- Se puede pasar a Rust código BSD, MIT o Apache si conserva su encabezado, su texto en `LICENSES/` y su fila en
  `LICENSES/README.md`.
- Los parámetros medidos (no dichos por la norma) se marcan como medidos en su comentario.
- Al abrir código ajeno, se anota en [Procedencia](#procedencia).

**Forma**
- Sin dependencias y sin `unsafe` (`#![forbid(unsafe_code)]`). Todo lo público lleva documentación.
- Código, comentarios, mensajes de error y pruebas en **inglés**. Commits, y lo que se habla, en **español**. Los dos README
  dicen lo mismo.
- Los commits: uno por formato o pieza, con sus pruebas.
- Un módulo y una `feature` por formato, todos en `default`. Un formato nuevo va en `src/lib.rs`, `Cargo.toml` (feature,
  `[[test]]`), la lista de `tests.yml`, los dos README y `LICENSES/` si es portado.
- `Decoder` recibe paquetes de un contenedor. `Reader<R: Read + Seek>` abre archivos: `next_frame`, `seek`, `frames`,
  `position`. Lee por ventanas: nunca carga el archivo entero.
- `Error::Unsupported` es «está bien, pero no lo sabemos leer»; `Invalid`, «está mal»; `Truncated`, «se acabó».
- Un archivo malo nunca provoca un `panic` ni un ciclo sin fin, y lo que sigue a un daño se decodifica.

## Parámetros

| Qué | Valor |
|---|---|
| Versión | 0.2.0, sin publicar en crates.io (la 0.1.0 tampoco se publicó) |
| Rust | Mínimo 1.80. El estilo (`fmt` y `clippy`) se revisa con 1.100 fijo |
| Licencia | `MPL-2.0 AND BSD-3-Clause AND Apache-2.0` |
| Salida | `f32` entrelazadas, ±1.0, todos los canales en el orden de un WAV, sin mezclar a estéreo |
| Rango dinámico (AC-3, DTS) | 1.0 por defecto, como pide la norma. **Nepantla usa 0.0**: la mezcla original |
| Nivel de los diálogos | Se informa (`dialogue_level`) y no se aplica |
| Escala del DTS | 2^-15.5, y 2^-23 en el LFE. **Medida**: la norma no la da |
| Ruido de AC-3 | Su semilla sale de cada trama: tras un salto suena igual |
| Al saltar, se decodifica antes | AC-3, 1 trama; DTS, 32 (con 8 aún se notaba la predicción, a -66 dB); Musepack 7, 32 tramas; Speex, 4000 muestras por cada 8 kHz; AMR, 50 tramas con voz, contando hacia atrás hasta 1500 de pausa |
| HE-AAC (`aac::Sbr`) | Hay que mirar unas 16 tramas: lo es si la mitad lleva SBR, y al menos 3 |
| Matroska | Un elemento que no sea audio, hasta 64 MB. Los tiempos, en `time_unit` nanosegundos |

## Qué hay

| Módulo | De dónde sale | En Nepantla |
|---|---|---|
| `ac3` (AC-3 y E-AC-3) | ETSI TS 102 366 V1.4.1 | Sí |
| `dts` (núcleo y Master Audio) | ETSI TS 102 114 V1.6.1 | Sí: `.dts`, `.dtshd`, WAV de CD y Matroska |
| `musepack` (versiones 7 y 8) | libmpcdec r495, BSD | Sí |
| `speex` | libspeex 1.2.1, BSD | Sí |
| `amr` (banda estrecha y ancha) | opencore-amr 0.1.6, Apache 2.0 | Sí, en `.amr`, `.awb`, y dentro de 3GP y MP4 |
| `adpcm` (IMA y Microsoft, en WAV) | Microsoft, *Multimedia Data Standards Update* | Sí |
| `matroska` | RFC 9559 y RFC 8794 | Sí, también las etiquetas y la carátula. Los capítulos los lee Symphonia, de `without_packets()` |
| `mpeg` (tramas de MP1, MP2 y MP3; no decodifica) | — | Sí, en los que no dicen cuánto duran, y para separar los pegados de distinto formato (`parts`) |
| `mp4` (lista de edición, y las muestras de una pista de AMR) | — | Sí |
| `pcm` (AIFF, CAF y RF64) | — | Sí: RF64, y los otros solo si están cortados |
| `flac` (tramas, de hasta 32 bits) | RFC 9639 | Sí, solo en los de 32 bits: lo demás, Symphonia |
| `ogg` (última página entera, y canciones pegadas) | — | Sí, en los cortados y en los encadenados |
| `sacd` (ISO de Super Audio CD) | Deducido de dos discos | Sí: como una sola canción |
| `dst` (compresión del SACD) | Notas de la norma, patente US 6,348,879 y medido en dos archivos | Sí, en las ISO de SACD (rama `motor/0.33.0`); en `.dff`, no |
| `aac` (detecta HE-AAC; no decodifica) | — | Sí. El HE-AAC lo decodifica Android |

`matroska`, `mpeg`, `mp4`, `pcm`, `ogg`, `aac` y `adpcm` reemplazan los 13 parches de Symphonia: Nepantla usa ya la 0.6.1 publicada, sin fork. Nepantla
fija esta librería por hash en `motor/Cargo.toml` y la usa desde `motor/src/codecs.rs` y `motor/src/contenedores.rs`.

## Cómo se prueba

Antes de cada push, todo esto tiene que pasar. GitHub hace lo mismo, con las pruebas en el Rust estable
(`.github/workflows/tests.yml`):

```sh
export RUSTFLAGS='-D warnings' RUSTDOCFLAGS='-D warnings'
cargo +1.100 fmt --check
cargo +1.100 test
cargo +1.100 clippy --all-targets
for f in aac ac3 adpcm amr dst dts flac matroska mp4 mpeg musepack ogg pcm sacd speex; do
  cargo +1.100 clippy --all-targets --no-default-features --features $f
done
cargo +1.100 doc --no-deps
cargo +1.80 build
```

**113 pruebas y 14 ejemplos de la documentación, 0 fallos.** No encadenes el push con `;` detrás de las pruebas: usa `&&`, o
mira el código de salida.

- **Archivos de prueba.** Solo tonos y ruido generados, en `tests/<formato>/`, con un README que dice cómo se hicieron. Las
  muestras de FFmpeg y de la gente tienen derechos: se usan en local y no se suben.
- **Contra qué se compara.** La biblioteca original en lo portado; ffmpeg como programa aparte en lo demás
  (`tools/compare.py`, con lo que abra el ejemplo `decode`).
- **Que la prueba sirva.** Cambia un número o un signo del decodificador: alguna prueba tiene que fallar. En AMR se hizo con
  40 cambios al azar; se notaron 31 y los otros 9 eran equivalentes o de una unidad entre miles.
- **Datos basura.** Cada formato tiene una prueba con archivos dañados al azar.
- **Al cambiar algo que use Nepantla**, corre también la suite del motor (541 pasan, 8 ignoradas).

### Lo medido

| Formato | Resultado |
|---|---|
| AC-3 y E-AC-3 | 90 a 143 dB bajo el audio contra ffmpeg, sin el ruido aleatorio; unos 35 archivos. Contra un decodificado de Nero, 0,0 a 0,2 dB por banda |
| DTS, núcleo | 100 a 126 dB en los generados. En los reales, unos 135 dB bajo el máximo. 200 saltos en cada uno de 38 archivos, todos en su sitio |
| DTS-HD sin núcleo | Idéntico al original, bit a bit |
| DTS-HD con núcleo | Unos 126 dB bajo el máximo; 68 dB en el LFE |
| Musepack | Diferencia máxima de 6·10⁻⁷ contra libmpcdec, en 14 archivos |
| Speex | 95 a 109 dB contra libspeex, en todos los modos |
| AMR, banda estrecha | Idéntico a opencore-amr en las 8 velocidades, también con pausas, pérdidas y daños |
| AMR, banda ancha | Idéntico, salvo donde el original se equivoca (abajo) |
| ADPCM | MS, igual que ffmpeg; IMA, igual que `audioop` de Python |
| Matroska | Los mismos paquetes que ffprobe en 10 archivos, y 3000 saltos, todos al paquete exacto. 100 000 archivos dañados y 540 000 saltos en ellos, 4 ms el peor |
| FLAC | La MD5 del archivo, en 32 bits con los canales juntos de las tres formas (ffmpeg y el codificador de referencia) |
| DST | 85 tramas de dos archivos (2 y 5 canales) y una propia: lo mismo que ffmpeg al pasarlas a PCM. El disco de Andrew entero, 563 964 tramas en estéreo y 5.1, sin errores, y 30 s oídos sin cortes; sus primeros 110 s, idénticos a ffmpeg en 77 982 912 muestras |
| Basura al azar | Más de 4 millones de tramas de AMR y 32 000 de DTS, sin `panic` |

Velocidad en un servidor de 2,1 GHz con un hilo, aproximada: AC-3 5.1, 200 veces el tiempo real; E-AC-3 7.1, 110; Musepack,
130; Speex, 430; AMR-WB, 240; DST, 17 en estéreo y 8 en 5.0.

En un teléfono (Motorola Edge 60 Fusion, 24 dic 2026), dentro del motor de Nepantla: DTS, 65 a 91; DTS-HD 7.1, 40; AC-3 5.1, 110;
E-AC-3 7.1, 64; Musepack, 208 a 230; Speex, 280; AMR, 830. No se cortan, y Andrew dice que suenan bien. DST, fuera de la app, en Termux y con todos
los núcleos (25 dic 2026): 38 a 46 en estéreo y 14 en 5.1. En la app, en estéreo y con la conversión a PCM: 10 de media, 7 de mínima.

### Volver a armar las comparaciones

Los programas de comparación no están en el repo. Se compilan de las fuentes originales:

- **Musepack:** `libmpc_0.1~r495.orig.tar.gz` (archivo de Ubuntu); de ahí salen el decodificador y `mpcenc`.
- **Speex:** `speex-1.2.1.tar.gz` (downloads.xiph.org), en coma flotante (`FLOATING_POINT`, `USE_SMALLFT`).
- **AMR:** `opencore-amr_0.1.6.orig.tar.gz`, y `vo-amrwbenc_0.1.3` para codificar banda ancha (archivo de Ubuntu). El
  original borra los 3 bits bajos (2 en banda ancha): compara con esa máscara. Para la banda ancha hay que corregir antes sus
  fallos.
- **Muestras:** `fate-suite.ffmpeg.org` (`ac3`, `eac3`, `dts`, `dts/dcadec-suite`, `amrnb`, `amrwb`, `musepack`, `speex`,
  `aac`) y `samples.ffmpeg.org/A-codecs`.

## Pendientes

### De la librería, por importancia

1. **AMR en un 3GP por fragmentos:** no suena (`Samples`, en `src/mp4.rs`, solo lee las tablas del `moov`), y no se usa su lista de edición. No se probó con
   grabaciones de un teléfono: los de las pruebas los armó ffmpeg con `-c copy`.
2. **DTS, lo que suena solo con su núcleo:** DTS-ES, 96/24, High Resolution, y Master Audio a más frecuencia que su núcleo.
   DTS Express no suena. Está en la norma (apartados 6 y 9). DTS-HD de más de 24 bits o con grupos de canales distintos,
   tampoco.
3. **DTS-HD con núcleo no es bit a bit:** falta la aritmética entera del núcleo y el filtro del LFE, que la norma no da.
4. **E-AC-3 sin comprobar:** acople mejorado, inversión de fase y deltas de asignación de bits. Siguen la norma, pero no
   apareció ningún archivo que los use. No está el arreglo del ruido antes de los golpes (E.2.7), que es opcional. De Atmos
   suena la mezcla, no los objetos.
5. **Matroska:** no descomprime pistas en zlib (`Track::encoded`), y no lee los capítulos.
6. **AC-3 dentro de un WAV** (IEC 61937): no se reconoce ni se probó.
7. **Pruebas que faltan:** el detector de HE-AAC solo tiene tramas sintéticas en el repo (con archivos reales se probó en
    local); en 32 bits compila, y las pruebas no se han corrido.
8. **DST, lo que falta** (`src/dst.rs`, en `adrcldev/bold-maxwell-h5fwkq`): probar más discos. En la app ya suena, con el de Andrew. Las tablas de una entrada dan
   `Unsupported`: las notas dicen que valen 128 y no se escriben, y ffmpeg 6.1.1 les lee una bandera y un valor. Los segmentos también, y ffmpeg
   tampoco los lee. El disco de Andrew no usa ninguno de los dos. La trama sin comprimir sigue las notas, sin comprobar: ffmpeg 6.1.1 la lee mal.
9. **Pocos ejemplos:** `decode` no abre contenedores; `sacd` comprueba un disco o guarda una parte en `.dff`.

### De Nepantla, relacionados

- **HE-AAC:** en un teléfono suena bien con el decodificador de Android. Los MP4 con `program config element` no abren (límite de
  Symphonia).
- **Textos de licencia.** «Ver licencias» en Acerca de dice «Próximamente». BSD y Apache piden que su texto acompañe a la
  app, y la MPL, decir dónde está el código: hay que ponerlo antes de repartirla. Están en `LICENSES/`.
- **DST:** Andrew ya leyó la norma (ISO/IEC 14496-3:2019, subparte 10) en una biblioteca y pasó notas con sus palabras (pendiente 8). Los detalles, en
  `docs/ESTADO-codecs.md` de Nepantla. Ojo: `dst-decoder` y `sacd-rs` dicen Apache 2.0, pero vienen de `sacd-ripper`.
- **ISO de SACD:** `sacd` ya la lee. Falta ver discos con títulos en japonés, con multicanal sin comprimir y de 4 u 8 GB enteros.
- **WMA:** no es viable sin FFmpeg, porque no hay norma pública.
- **Pistas virtuales** (`.cue` e índice de la ISO): bloque final, cuando la interfaz esté en `main`.
- **Licencia de Nepantla:** sin escoger. libsoxr es LGPL 2.1 y pone condiciones al repartir la app.

## Qué falló y qué enseñó

**De las normas**
- `pdftotext` pierde raíces, signos y exponentes. Un √2 perdido dejó el E-AC-3 3 dB más fuerte. **Las fórmulas se miran en la
  página, como imagen.**
- La norma de DTS tiene erratas: un libro de códigos (D129) repite el nivel 37 donde va −37, a otro (D65) le faltan ±31 y
  ±32, que están en la V1.3.1, y «24» es 2⁴ en D.10.2. Se detecta sumando los códigos: la suma de Kraft tiene que dar 1.
- El DTS-HD con núcleo va en este orden: se deshace la mezcla, se recorta y al final se suma el residuo.

**De las bibliotecas originales**
- opencore-amr, en banda ancha: tras una trama perdida enmudece, promedia la energía de las pausas entre 8 en vez de 4, y
  algunos números se desbordan. Se siguió 3GPP TS 26.191 (6.2.3).
- ffmpeg 6.1.1 redondea el ADPCM de la IMA de otra forma, falla en un caso de AC-3 con bloques cortos, y con `-bitexact`
  decodifica DTS en enteros. No es la verdad absoluta: ante una diferencia, busca una tercera referencia.
- libmpc trae una cabecera LGPL (`minimax.h`) y un `crc32.c` sin licencia clara. No se portaron.

**Nuestros**
- ffmpeg no dice a qué nivel va cada etiqueta de un Matroska, y la norma manda leerlo como «del álbum»: el artista de la canción salía como el del disco. Y pone el
  título fuera de las etiquetas, y la carátula, si se copia, como una pista de video. **Lo que un programa muy usado hace distinto de la norma se lee como él.**
- En Matroska, un grupo dañado que decía terminar antes de su propia marca hacía que la búsqueda volviera atrás sin fin. La prueba de basura buscaba una sola
  vez por archivo y no lo encontró. **Lo que avanza por lo que dice el archivo comprueba que de verdad avanza.**
- El margen al final de una trama de DST se midió con dos archivos, y el 0,6 % de un disco comercial no cabía: se oía como detalles que faltaban.
  **Un límite medido en pocos archivos se pone holgado**, y se busca otra señal para lo dañado.
- En DST, las notas de la norma traían varios datos que no eran (el índice de la tabla, el ancho del decodificador aritmético, el bit extra). **Los
  apuntes se prueban con tramas reales antes de darlos por buenos**, y una prueba con lo que esos archivos no usan encontró otro más.
- En varios MP3 pegados, la primera trama de cada uno lleva su Xing y no es audio: si se decodifica, agrega 26 ms de silencio en cada unión.
- En `pcm`, el tamaño de un trozo se sumaba a su posición sin mirar si cabía: uno imposible volvía al principio y no acababa nunca, o anunciaba miles
  de años de duración. **Lo que dice el archivo se suma con `checked_add`.** La prueba de basura cambia bytes sueltos, y no llegó a un tamaño así.
- El detector de HE-AAC pasaba sus pruebas y fallaba en 4 archivos reales: el relleno puede llevar cualquier cosa. **Prueba
  con archivos de otros codificadores antes de darlo por bueno.**
- AMR sonaba con otro volumen al saltar justo después de una pausa: el decodificador recuerda la voz de antes.
- En Matroska en vivo con video, 5 de 400 saltos caían un paquete tarde: el bueno estaba al final del grupo anterior.
- Al quitar el fork, un MKA cortado perdía sus etiquetas, y ninguna prueba lo notaba. De ahí salió `without_packets()`.
- Matroska redondea a milisegundos: el retardo del AC-3 (256 muestras) se pone exacto, no se lee de ahí.
- Un MP4 roto a propósito acababa con la pila, porque sus cajas se leían por recursión y sin tope: eso no es un `panic`, no se
  atrapa y cierra el programa. **Lo que baja por recursión lleva un tope.** Los datos basura al azar no lo encontraron.
- Un `.ac3` que cambiaba de canales a la mitad daba tramas con otros canales, y quien lo usaba las leía mal. Ahora salen siempre
  los mismos (`AudioBuffer::rearrange`), y el lector nota que las tramas cambian de tamaño.
- GitHub estuvo en rojo desde el primer commit y no se miró: un `clippy` más nuevo se quejaba. Por eso el estilo va con una
  versión fija. **Mira GitHub después de cada push.**
- `4b935c5` se subió con una prueba en rojo, por encadenar comandos. Lo corrige `54d3ebe`.

## Procedencia

Para que quien siga pueda decir con certeza de dónde salió todo:

- **AC-3 y DTS:** desde las normas. No se usó código de otros decodificadores.
- **Matroska y los demás lectores** (`mp4`, `mpeg`, `pcm`, `ogg`, `adpcm`, `aac`): desde las normas y los formatos publicados. Se
  leyó el código de Symphonia y de su fork (MPL-2.0, la misma licencia) para que Nepantla se comportara igual; no se copió.
- **Qué se abrió de FFmpeg:** al medir cuánto pesaría, antes de escribir nada, se compiló como programa y se vieron su
  `configure`, los encabezados de licencia de `dstdec.c` y `sacddec.c`, y unas 40 líneas sueltas de búsquedas en `dstdec.c`,
  `dcadec.c` y `ac3dec.c`. Ningún algoritmo. No hay que abrir más.
- **Crates:** de `dst-decoder` (Apache 2.0) se vieron unas 120 líneas de su interfaz, y se ejecutó para medir su velocidad;
  de `sacd-rs` (Apache 2.0), los nombres de las estructuras del disco. Quien escriba DST o SACD debe saberlo. De otros
  (`oxideav-aac`, `-ac3`, `-speex`, `-musepack`, `-wma`), su README.
- **Las tablas de D.10 (DTS)** están medidas (24 dic 2026, decisión de Andrew): `tools/measure_dts.py` escribe archivos DTS
  con cada entrada, los pasa por ffmpeg como programa aparte y saca los números del sonido. No se abrió su código. Salieron
  idénticas a las de `oxideav-dts` (MIT), que solo se usaron para comparar, en local; de ese crate se leyeron su README y el
  inicio de su archivo de tablas. `dcadec` y las tablas de FFmpeg son LGPL: se propuso portarlas y se descartó.
- **`sacd`:** deducido de los datos de dos discos (24 dic 2026): el de Andrew, en DST, y `sacd.iso` de la colección de FFmpeg, con el
  estéreo sin comprimir. Antes se habían visto la cabecera de `sacddec.c` de FFmpeg (LGPL), con su comentario general, y unas 40 líneas
  sueltas de `sacd-rs` (nombres de las marcas y tamaños de bloque). Ningún algoritmo. La única especificación encontrada está
  marcada «Confidencial» por Philips: se vieron su portada y algunos resultados de búsqueda, y se descartó. No usarla.
- **`dst`** (24 dic 2026): la norma no se le dio a la IA, porque parece que las condiciones de la ISO no lo permiten; no se pudieron abrir para
  confirmarlo. Andrew la leyó y contestó un cuestionario. De la muestra pública de la enmienda 6 se leyeron los apartados 10.3.2 a 10.4.4. La
  cabecera sale de la patente US 6,348,879, vencida. Las notas son los apuntes de Andrew, ordenados con ayuda de otra IA, y tenían
  partes que se contradecían. De las segundas, sobre lo comprimido, salieron las constantes y el redondeo, y se midió con ffmpeg cuáles eran,
  entre todas las combinaciones que decían. El decodificador aritmético, el índice de la tabla, el historial inicial y el bit extra están
  medidos con `dst-64fs44-2ch.dff` y `2ch-dsd_5ch-dst.iso`, de la colección de FFmpeg, y con ffmpeg como programa aparte. No se abrió código. La IA
  probó antes que otros los valores que recordaba (12 bits, desplazamiento de 3), y quedaron porque dan los bits exactos.
- Quien escribió esto es un modelo de IA, y no puede asegurar que en su entrenamiento no hubiera código parecido.

**Patentes** (de foros y noticias; no es consejo legal): DST, las que se encontraron de Philips en EE. UU. figuran vencidas en Google Patents, la
última en junio de 2025; AC-3, vencidas en 2017; E-AC-3, parece que en enero de 2026; el
núcleo de DTS, vencidas por cálculo de fechas; DTS-HD, quizá hasta febrero de 2027; HE-AAC, probablemente vigentes, y por eso
lo decodifica Android.

## Propuestas

Ninguna está aprobada: hay que preguntar antes de empezarlas.

1. **Que `mp4` entregue los paquetes de cualquier pista.** Quizá resolvería los HE-AAC que Symphonia no abre.
2. **Publicar la 0.2.0:** con el PR a `main` unido, etiqueta y registro de cambios. Después, crates.io.
3. **Más ejemplos:** sacar una pista de un MKA y decodificarla, y saltar a un punto.
4. **Prueba con datos basura más larga en GitHub**, una vez por semana, y las pruebas en 32 bits.
5. **Medir en un teléfono** cuánta batería gasta cada formato. Cuánto tarda ya está medido (arriba).
6. **Las extensiones de DTS** (96/24, ES, High Resolution, Express), solo si alguien tiene archivos así. Express está entero en la norma
   (apartado 9); para unir las bandas de 192 kHz, la norma no da el filtro.
