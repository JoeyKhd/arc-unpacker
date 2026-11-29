/* arc-unpack's bridge to the LZMA SDK 25.01 decoder (third_party/lzma-sdk-25.01, public domain),
   used by src/lzma.rs. The decoder's state (CLzmaDec) stays on this side, so the Rust code never
   depends on its layout. The SDK's file is part of this translation unit, as FreeArc's C_LZMA.cpp
   does it, for kMatchSpecLenStart. On x86-64 Windows, build.rs defines Z7_LZMA_DEC_OPT and links
   LzmaDecOpt.asm, which supplies the decode loop. */

#include <stdlib.h>

#include "LzmaDec.c"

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
