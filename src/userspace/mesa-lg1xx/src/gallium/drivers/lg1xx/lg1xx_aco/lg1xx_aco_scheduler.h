/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO -- instruction scheduler boundary.
 *
 * Mirrors ACO's aco_scheduler.cpp / aco_scheduler_ilp.cpp.  M2c keeps the
 * identity (def-before-use) order -- it is a legal schedule because the isel
 * emits SSA in dependency order and the ISA pins no mandatory waitcnt/NOP
 * latency rules -- and adds a legality check that rejects def-after-use order.
 * GCN-semantics reordering + s_waitcnt placement is deferred until the LG1xx
 * latency table is pinned on hardware (see lg1xx_aco_scheduler.cpp).
 */

#ifndef LG1XX_ACO_SCHEDULER_H
#define LG1XX_ACO_SCHEDULER_H

#include "lg1xx_aco_ir.h"

namespace lg1xx_aco {

/* Keep identity order, verifying it is def-before-use (a legal schedule).
 * Returns false if a temp is used before its in-block definition. */
bool schedule(Program &prog);

} /* namespace lg1xx_aco */

#endif /* LG1XX_ACO_SCHEDULER_H */
