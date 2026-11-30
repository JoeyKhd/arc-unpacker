/* arc-unpack's bridge to the LZMA SDK 25.01 decoders (third_party/lzma-sdk-25.01, public domain):
   LZMA for src/lzma.rs, LZMA2 for src/xz.rs. The decoders' states (CLzmaDec, CLzma2Dec) stay on
   this side, so the Rust code never depends on their layout. The SDK's files are part of this
   translation unit, as FreeArc's C_LZMA.cpp does it, for kMatchSpecLenStart. On x86-64 Windows,
   build.rs defines Z7_LZMA_DEC_OPT and links LzmaDecOpt.asm, which supplies the decode loop of
   both (Lzma2Dec.c decodes each LZMA chunk with LzmaDec_DecodeToDic). */

#include <stdlib.h>

#include "LzmaDec.c"
#include "Lzma2Dec.c"

static void *ArcuAlloc(ISzAllocPtr p, size_t size) { (void)p; return malloc(size); }
static void ArcuFree(ISzAllocPtr p, void *address) { (void)p; free(address); }
static const ISzAlloc arcu_alloc = { ArcuAlloc, ArcuFree };

/* A decoder for the 5 property bytes `props` (lc/lp/pb, dictionary size) that writes into the
   caller's window `dic` of `dic_size` bytes: at least the dictionary, or all of the output if that
   is less. Returns NULL with *res set (SZ_ERROR_UNSUPPORTED, SZ_ERROR_MEM) when it can't start. */
CLzmaDec *arcu_lzma_new(const Byte *props, Byte *dic, size_t dic_size, int *res)
{
  CLzmaDec *p = (CLzmaDec *)malloc(sizeof(CLzmaDec));
  if (!p)
  {
    *res = SZ_ERROR_MEM;
    return NULL;
  }
  LzmaDec_Construct(p);
  *res = LzmaDec_AllocateProbs(p, props, LZMA_PROPS_SIZE, &arcu_alloc);
  if (*res != SZ_OK)
  {
    free(p);
    return NULL;
  }
  p->dic = dic;
  p->dicBufSize = dic_size;
  LzmaDec_Init(p);
  return p;
}

/* Decodes into the window up to position `dic_limit`, from at most *src_len bytes of `src`.
   *src_len becomes the number of bytes used, *status the ELzmaStatus. Returns the SRes. When the
   window is full (position = its size), call arcu_lzma_rewind first. */
int arcu_lzma_decode(CLzmaDec *p, size_t dic_limit, const Byte *src, size_t *src_len, int *status)
{
  ELzmaStatus st;
  SRes res = LzmaDec_DecodeToDic(p, dic_limit, src, src_len, LZMA_FINISH_ANY, &st);
  *status = (int)st;
  return res;
}

/* Where the next decoded byte goes in the window. */
size_t arcu_lzma_pos(const CLzmaDec *p) { return p->dicPos; }

/* Starts the window over at its beginning (the history wraps around). */
void arcu_lzma_rewind(CLzmaDec *p) { p->dicPos = 0; }

/* Whether the output stopped inside a match: bytes of it are still to be written. */
int arcu_lzma_in_match(const CLzmaDec *p) { return p->remainLen != 0 && p->remainLen < kMatchSpecLenStart; }

/* Frees the decoder (not the caller's window). */
void arcu_lzma_free(CLzmaDec *p)
{
  if (!p)
    return;
  LzmaDec_FreeProbs(p, &arcu_alloc);
  free(p);
}

/* ---------- LZMA2 ---------- */

/* An LZMA2 decoder for the dictionary byte `prop` (xz's LZMA2 filter property, 0-40) that
   writes into the caller's window `dic` of `dic_size` bytes, at least the dictionary the byte
   gives. It starts as Lzma2Dec_Init leaves it: the first chunk must reset the dictionary.
   Returns NULL with *res set (SZ_ERROR_UNSUPPORTED for a byte over 40, SZ_ERROR_MEM) when it
   can't start. */
CLzma2Dec *arcu_lzma2_new(Byte prop, Byte *dic, size_t dic_size, int *res)
{
  CLzma2Dec *p = (CLzma2Dec *)malloc(sizeof(CLzma2Dec));
  if (!p)
  {
    *res = SZ_ERROR_MEM;
    return NULL;
  }
  Lzma2Dec_CONSTRUCT(p)
  *res = Lzma2Dec_AllocateProbs(p, prop, &arcu_alloc);
  if (*res != SZ_OK)
  {
    free(p);
    return NULL;
  }
  p->decoder.dic = dic;
  p->decoder.dicBufSize = dic_size;
  Lzma2Dec_Init(p);
  return p;
}

/* Starts the decoder over for the next xz block (of the same dictionary byte): its window from
   the beginning, and a dictionary reset expected first. */
void arcu_lzma2_init(CLzma2Dec *p) { Lzma2Dec_Init(p); }

/* As arcu_lzma_decode: decodes into the window up to `dic_limit` from at most *src_len bytes of
   `src` (*src_len becomes the bytes used, *status the ELzmaStatus); LZMA_STATUS_FINISHED_WITH_MARK
   once the LZMA2 end marker (control byte 0) is read. */
int arcu_lzma2_decode(CLzma2Dec *p, size_t dic_limit, const Byte *src, size_t *src_len, int *status)
{
  ELzmaStatus st;
  SRes res = Lzma2Dec_DecodeToDic(p, dic_limit, src, src_len, LZMA_FINISH_ANY, &st);
  *status = (int)st;
  return res;
}

size_t arcu_lzma2_pos(const CLzma2Dec *p) { return p->decoder.dicPos; }

void arcu_lzma2_rewind(CLzma2Dec *p) { p->decoder.dicPos = 0; }

void arcu_lzma2_free(CLzma2Dec *p)
{
  if (!p)
    return;
  Lzma2Dec_FreeProbs(p, &arcu_alloc);
  free(p);
}
