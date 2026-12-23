# Licences

What is written for this library is under the MPL-2.0, which is in [LICENSE](../LICENSE). What is ported from other
libraries keeps their licence, and each file says so at the start:

| Part | Comes from | Licence |
|---|---|---|
| `src/amr/ops.rs`, `src/amr/pauses.rs`, `src/amr/narrow` and `src/amr/wide` | opencore-amr 0.1.6, by PacketVideo, with portions of the 3GPP | Apache License 2.0: [OpenCORE.txt](OpenCORE.txt) |
| `src/musepack` | libmpcdec r495, by The Musepack Development Team | 3-clause BSD: [Musepack.txt](Musepack.txt) |
| `src/speex` | libspeex 1.2.1, by the Xiph.Org Foundation, Jean-Marc Valin and others | 3-clause BSD: [Speex.txt](Speex.txt) |

These licences ask for their text to go with the programs that use that part, for example in their page of credits. A
program that leaves out a part (`default-features = false`) does not need its notice.
