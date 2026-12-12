#ifndef NEBULAR_H
#define NEBULAR_H

#include "tlsr8359.h"

#ifndef RAM_ONLY_SAFE
#define RAM_ONLY_SAFE 0
#endif

enum {
    PANEL_COL_BYTES = 23,
    PANEL_ROWS = 384,
    PLANE_SIZE = PANEL_COL_BYTES * PANEL_ROWS,
    FRAME_SIZE = 2 * PLANE_SIZE,
    LUT_SIZE = 227,
    LUT_CRC_SIZE = LUT_SIZE + 1,
    SLOT_COUNT = 16,
    SLOT_NAME_SIZE = 32,
    SLOT_LIST_SIZE = SLOT_COUNT * 40,
    FLASH_SIZE = 0x80000,
    TICKS_PER_MS = 24000
};

#define SYS_TICK (reg_tmr0_tick)

#define FB_CURR ((volatile uint8_t *)0x844000u)
#define FB_PREV_BW ((volatile uint8_t *)0x848500u)
#define LUT_RAM ((volatile uint8_t *)0x84a780u)
#define MAILBOX_RAM ((volatile uint32_t *)0x84a880u)
#define MAILBOX_DOORBELL ((volatile uint8_t *)0x84a8c4u)
#define SCRATCH_RAM ((uint8_t *)0x84a980u)
#define BOOT_MAGIC 0x3142454eu
#define CRC32_INIT 0xffffffffu

enum {
    OP_PING = 0x01,
    OP_FULL_REFRESH = 0x02,
    OP_REGION_REFRESH = 0x03,
    OP_PARTIAL_BW_REFRESH = 0x04,
    OP_FAST_BW_FULL = 0x05,
    OP_CLEAN_REFRESH = 0x06,
    OP_CLEAR_SCREEN = 0x07,
    OP_SET_LUT = 0x08,
    OP_PANEL_SLEEP = 0x09,
    OP_PANEL_WAKE = 0x0a,
    OP_INSPECT_PANEL = 0x0b,
    OP_SET_LED = 0x0c,
    OP_FLASH_READ = 0x10,
    OP_SLOT_LIST = 0x11,
    OP_SLOT_SAVE = 0x12,
    OP_SLOT_LOAD = 0x13,
    OP_SLOT_ERASE = 0x14,
    OP_CONFIG_GET = 0x15,
    OP_CONFIG_SET = 0x16,
    OP_REBOOT = 0x1f,
    EVENT_BOOT = 0x8000,
    EVENT_PROGRESS = 0x8001
};

typedef enum {
    STATUS_OK = 0,
    STATUS_ERR_CRC = 1,
    STATUS_ERR_BAD_OP = 2,
    STATUS_ERR_BAD_ARG = 3,
    STATUS_ERR_TIMEOUT = 4,
    STATUS_ERR_PANEL_STATE = 5,
    STATUS_ERR_FLASH = 6,
    STATUS_ERR_SLOT_EMPTY = 7,
    STATUS_RAM_SAFE_MODE = 8
} Status;

typedef struct {
    uint32_t seq;
    uint32_t op;
    uint32_t args[4];
    uint32_t crc;
    uint8_t extra[SLOT_NAME_SIZE];
} Request;

typedef struct {
    uint16_t a;
    uint16_t b;
    uint16_t c;
    uint16_t d;
} PanelWindow;

typedef struct {
    uint8_t awake;
    uint8_t partial_active;
    uint16_t partial_count;
    uint8_t temp_raw[2];
    uint8_t custom_lut_loaded;
} PanelState;

typedef struct {
    uint8_t jedec[3];
    uint8_t status;
} FlashIdentity;

/* Wire and on-flash layout. The TC32 stores naturally aligned words LE. */
typedef struct {
    uint32_t magic;
    uint8_t version;
    uint8_t boot_mode;
    uint8_t boot_slot;
    uint8_t boot_refresh_mode;
    uint8_t auto_clean_limit;
    uint8_t reserved[3];
    uint32_t crc;
} Config;

typedef char config_size_check[sizeof(Config) == 16 ? 1 : -1];

extern const PanelWindow full_window;
extern PanelState panel_state;
extern FlashIdentity flash_identity;

uint32_t crc32_word(uint32_t crc, uint32_t value);
uint32_t crc32_bytes(uint32_t crc, const volatile uint8_t *data, uint32_t size);
void put_le16(uint8_t *out, uint16_t value);
void put_le32(uint8_t *out, uint32_t value);
uint32_t get_le32(const volatile uint8_t *data);

void delay_cycles(uint32_t cycles);
void delay_ms(uint32_t ms);
uint32_t uptime_ms(void);
uint8_t analog_read(uint8_t addr);
void analog_write(uint8_t addr, uint8_t value);
void pin_write(unsigned int pin, bool high);
void pin_output(unsigned int pin, bool high);
void board_init(void);
uint8_t led_set(uint8_t state);

void uart_send_boot_marker(void);
void uart_flush(void);
void protocol_init(uint32_t token);
void reply(uint32_t seq, uint16_t op, Status status, const uint8_t *data, uint16_t size);
void refresh_started(uint8_t mode);
void request_read(Request *request);
bool request_crc_valid(const Request *request);

void panel_init(void);
Status panel_wake(void);
void panel_sleep(void);
Status panel_inspect(uint8_t *out);
Status panel_set_lut(uint32_t border, uint32_t source);
Status panel_refresh(uint8_t mode, const PanelWindow *window, bool full_mask,
                     bool keep_awake, uint32_t *refresh_ms);

void flash_wake(void);
void flash_identify(void);
Status flash_read(uint32_t address, volatile uint8_t *data, uint32_t size);
Status slot_list(uint8_t *out);
Status slot_load(uint32_t slot);
void config_get(Config *config);
#if !RAM_ONLY_SAFE
Status slot_save(uint32_t slot, uint32_t flags, const uint8_t *name);
Status slot_erase(uint32_t slot);
Status config_set(Config *config, const uint32_t *args);
#endif

#endif
