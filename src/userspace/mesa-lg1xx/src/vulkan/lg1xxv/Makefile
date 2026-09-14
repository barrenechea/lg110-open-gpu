# lg1xxv — LG110 (7A2000) Vulkan ICD, standalone build (V1.2: links lg1xx winsys).
#
# Does NOT integrate with the mesa meson build.  Produces a single shared
# object (libvulkan_lg1xx.so) and an ICD manifest with an ABSOLUTE library
# path so VK_DRIVER_FILES works from any cwd.
#
# V1.2/V1.3 links five gallium assets VERBATIM (no source modification):
#   src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c  (BO/VA/ctx/fence/submit ioctls)
#   src/gallium/winsys/lg1xx/drm/lg1xx_vamgr.c   (interval VA manager)
#   src/gallium/drivers/lg1xx/lg1xx_state.c      (DRAW#1 state-block builder)
#   src/gallium/drivers/lg1xx/lg1xx_state_map.c  (CB/VBO SRD encoders)
#   src/gallium/drivers/lg1xx/lg1xx_readback.c   (lg1xx_cb_read px0 verdict)
# The winsys needs three tiny mesa util headers (u_memory/u_math/os_time); the
# self-contained shims live in include/util/ so the build stays independent.
#
#   make           -> libvulkan_lg1xx.so + lg1xxv_icd.loongarch64.json
#   make check     -> offline self-test (dlopen + function resolution + DRAW#1
#                     IB byte-goldens + real-winsys table wiring, NO GPU)
#   make clean

CC       ?= gcc
CFLAGS   ?= -O2 -g -Wall -Wextra

# Mesa paths (this dir is refs/mesa-modern/src/vulkan/lg1xxv):
#   ../../..  = refs/mesa-modern            (include/drm-uapi)
#   ../..     = refs/mesa-modern/src        (gallium/...)
MESA_TOP       := ../../..
MESA_INC       := $(MESA_TOP)/include
GALLIUM_WINSYS := ../../gallium/winsys/lg1xx/drm
GALLIUM_WINSYS_TOP := ../../gallium/winsys   # for "lg1xx/drm/lg1xx_winsys.h" (readback)
GALLIUM_DRIVER := ../../gallium/drivers/lg1xx

# _GNU_SOURCE: the linked lg1xx winsys uses eventfd() / F_DUPFD_CLOEXEC and
# lg1xxv_device.c uses O_CLOEXEC, all of which glibc gates behind it.
CFLAGS   += -std=c11 -D_GNU_SOURCE -fPIC -fno-strict-aliasing -Iinclude \
            -I$(MESA_INC) -I$(GALLIUM_WINSYS) -I$(GALLIUM_WINSYS_TOP) \
            -I$(GALLIUM_DRIVER)
LDFLAGS  ?=
LDFLAGS  += -shared

TARGET        = libvulkan_lg1xx.so
BUILD         = build
ICD_JSON      = lg1xxv_icd.loongarch64.json
VERSION_SCRIPT= lg1xxv.map

SRCS = \
	lg1xxv_common.c \
	lg1xxv_entrypoints.c \
	lg1xxv_instance.c \
	lg1xxv_physical_device.c \
	lg1xxv_device.c \
	lg1xxv_winsys.c \
	lg1xxv_clear.c \
	lg1xxv_device_memory.c \
	lg1xxv_image.c \
	lg1xxv_queue.c \
	lg1xxv_cmd_buffer.c \
	lg1xxv_sync.c

OBJS = $(SRCS:%.c=$(BUILD)/%.o)

# Gallium assets linked verbatim (NOT modified — red-line compliant).
GALLIUM_OBJS = \
	$(BUILD)/lg1xx_winsys.o \
	$(BUILD)/lg1xx_vamgr.o \
	$(BUILD)/lg1xx_state.o \
	$(BUILD)/lg1xx_state_map.o \
	$(BUILD)/lg1xx_readback.o

ALL_OBJS = $(OBJS) $(GALLIUM_OBJS)

HDRS = lg1xxv_common.h lg1xxv_winsys.h lg1xxv_clear.h \
       include/vulkan/vulkan.h include/vulkan/vk_icd.h

all: $(TARGET) $(ICD_JSON)

$(BUILD):
	mkdir -p $(BUILD)

# Local lg1xxv sources.
$(BUILD)/%.o: %.c $(HDRS) | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

# Gallium assets (out-of-tree explicit rules; headers resolve via -I paths).
$(BUILD)/lg1xx_winsys.o: $(GALLIUM_WINSYS)/lg1xx_winsys.c | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@
$(BUILD)/lg1xx_vamgr.o: $(GALLIUM_WINSYS)/lg1xx_vamgr.c | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@
$(BUILD)/lg1xx_state.o: $(GALLIUM_DRIVER)/lg1xx_state.c | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@
$(BUILD)/lg1xx_state_map.o: $(GALLIUM_DRIVER)/lg1xx_state_map.c | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@
$(BUILD)/lg1xx_readback.o: $(GALLIUM_DRIVER)/lg1xx_readback.c | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(TARGET): $(ALL_OBJS) $(VERSION_SCRIPT)
	$(CC) $(LDFLAGS) \
		-Wl,--version-script=$(VERSION_SCRIPT) \
		-Wl,-soname,$(TARGET) \
		-o $@ $(ALL_OBJS)

# Generate the ICD manifest with the real absolute library path.
$(ICD_JSON): lg1xxv_icd.json.in $(TARGET)
	@sed -e 's|@LIBRARY_PATH@|$(abspath $(TARGET))|g' $< > $@
	@echo "  ICD manifest: $(abspath $(ICD_JSON)) -> $(abspath $(TARGET))"

# Offline self-tests (NO GPU, NO /dev/dri):
#   smoke_test      dlopen the .so + full object graph + clear (host emulation)
#   clear_selftest  byte-level: CB SRD / h13-h14 / BGRA8 goldens
#   submit_selftest V1.2: real winsys table wiring + DRAW#1 IB byte-goldens
#   sync_selftest   V1.3: semaphore/fence/timeline object graph (host emulation)
#   readback_selftest V1.3: lg1xx_cb_read linkage + px0 golden
#   hw_clear_client V1.3: independent Vulkan client (init + single clear +
#                          readback verdict).  Offline run == stub smoke, NO
#                          /dev/dri; real-machine run is LG1XXV_HW=1 gated.
check: $(TARGET) hw_clear_client
	$(CC) $(CFLAGS) -o $(BUILD)/smoke_test tests/smoke_test.c -ldl
	$(CC) $(CFLAGS) -I. -o $(BUILD)/clear_selftest tests/clear_selftest.c \
		lg1xxv_clear.c lg1xxv_winsys.c $(GALLIUM_OBJS)
	$(CC) $(CFLAGS) -I. -o $(BUILD)/submit_selftest tests/submit_selftest.c \
		lg1xxv_winsys.c $(GALLIUM_OBJS)
	$(CC) $(CFLAGS) -o $(BUILD)/sync_selftest tests/sync_selftest.c -ldl
	$(CC) $(CFLAGS) -I. -o $(BUILD)/readback_selftest tests/readback_selftest.c \
		$(BUILD)/lg1xx_readback.o $(BUILD)/lg1xx_winsys.o $(BUILD)/lg1xx_vamgr.o
	$(BUILD)/smoke_test ./$(TARGET)
	$(BUILD)/clear_selftest
	$(BUILD)/submit_selftest
	$(BUILD)/sync_selftest ./$(TARGET)
	$(BUILD)/readback_selftest
	$(BUILD)/hw_clear_client ./$(TARGET)

# The standalone hw-clear client (independent Vulkan loader-ABI binary).  It
# dlopens the ICD at runtime, so it only needs the include/ headers + -ldl.
# OFFLINE run (no LG1XXV_HW) == the stub smoke: never touches /dev/dri.
hw_clear_client: $(TARGET)
	$(CC) $(CFLAGS) -o $(BUILD)/hw_clear_client tests/hw_clear_client.c -ldl

clean:
	rm -rf $(BUILD) $(TARGET) $(ICD_JSON)

.PHONY: all check clean hw_clear_client
