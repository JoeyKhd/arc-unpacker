# LZMA SDK 25.01: the LZMA decoder

The decoder arc-unpack uses for FreeArc's `lzma` method (`src/lzma.rs`, through `src/lzma_sdk.c`).
These are unchanged files from the official 7-Zip repository, <https://github.com/ip7z/7zip>, tag
`25.01` (commit `5e96a8279489832924056b1fa82f29d5837c9469`), at the same paths. Only the files the
decoder needs are here.

| File | Git blob at the tag | Header |
| --- | --- | --- |
| `C/LzmaDec.c` | `69bb8bba9d42ccebb3d953d95585183cdc71ac19` | `LzmaDec.c -- LZMA Decoder` / `2023-04-07 : Igor Pavlov : Public domain` |
| `C/LzmaDec.h` | `b0ce28fa02a1adc422b7269c4e6d2c2d26fc60b9` | `LzmaDec.h -- LZMA Decoder` / `2023-04-02 : Igor Pavlov : Public domain` |
| `C/7zTypes.h` | `5b77420a3b2fb73c43be9d56292c75e86c97e59f` | `7zTypes.h -- Basic types` / `2024-01-24 : Igor Pavlov : Public domain` |
| `C/Compiler.h` | `b266b277bdb30ffb2b8b7ecfc51ae7a0989056bb` | `Compiler.h : Compiler specific defines and pragmas` / `: Igor Pavlov : Public domain` |
| `C/Precomp.h` | `7747fdd74c64b4761be0b9eebd2347215ee2cd40` | `Precomp.h -- precompilation file` / `2024-01-25 : Igor Pavlov : Public domain` |
| `Asm/x86/LzmaDecOpt.asm` | `7c568df1d2e643b994d35edce0b183f62e921f44` | `LzmaDecOpt.asm -- ASM version of LzmaDec_DecodeReal_3() function` / `2024-06-18: Igor Pavlov : Public domain` |
| `Asm/x86/7zAsm.asm` | `8910d16c6057d70cb52684b63c30aea9df496f9b` | `7zAsm.asm -- ASM macros` / `2023-12-08 : Igor Pavlov : Public domain` |

All of them say they are public domain in their first lines (quoted above).

`build.rs` compiles them with the cc crate. On `x86_64-pc-windows-msvc` it defines
`Z7_LZMA_DEC_OPT` and assembles `LzmaDecOpt.asm` with ml64, which replaces the C decode loop
(`LzmaDec_DecodeReal_3`). Every other target (the i686 cls-host and unarc-host builds compile the
same library) uses the plain C loop.

To update: fetch the same paths at a newer tag, check that the headers still say public domain, and
update the tag, commit and blob ids above. `src/lzma_sdk.c` reads `CLzmaDec` fields and the
`kMatchSpecLenStart` constant, so check those when `LzmaDec.h` or `LzmaDec.c` change.
