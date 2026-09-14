/*
 * lg1xxv — small shared helpers (alloc/free).  The skeleton ignores
 * VkAllocationCallbacks and always uses malloc/free.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 */
#include "lg1xxv_common.h"

#include <stdlib.h>

void *
lg1xxv_alloc(size_t size)
{
   return calloc(1, size);
}

void
lg1xxv_free(void *ptr)
{
   free(ptr);
}
