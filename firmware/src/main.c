#include "nebular.h"

static uint8_t chip_id[4];
static uint8_t led_state;
static Config config;
static uint32_t current_seq;
static uint8_t current_doorbell;

static void info_payload(uint8_t *out)
{
    out[0] = 1;
    out[1] = 0;
    out[2] = 0;
    out[3] = RAM_ONLY_SAFE;
    for (unsigned int i = 0; i < sizeof(chip_id); ++i) {
        out[4 + i] = chip_id[i];
    }
    for (unsigned int i = 0; i < sizeof(flash_identity.jedec); ++i) {
        out[8 + i] = flash_identity.jedec[i];
    }
    out[11] = flash_identity.status;
    out[12] = panel_state.awake;
    out[13] = panel_state.partial_active;
    put_le16(out + 14, panel_state.partial_count);
    put_le16(out + 16, ((uint16_t)panel_state.temp_raw[0] << 8) | panel_state.temp_raw[1]);
    out[18] = led_state;
    out[19] = panel_state.custom_lut_loaded;
    out[20] = config.boot_mode;
    out[21] = config.boot_slot;
    out[22] = config.auto_clean_limit;
    out[23] = 0;
    put_le32(out + 24, uptime_ms());
}

void refresh_started(uint8_t mode)
{
    uint8_t event[] = {1, mode};
    reply(current_seq, EVENT_PROGRESS, STATUS_OK, event, sizeof(event));
    uart_flush();
}

static Status refresh(uint8_t mode, const PanelWindow *window, bool full_mask,
                      bool keep_awake, uint8_t *out, uint16_t *size)
{
    uint32_t refresh_ms;
    Status status = panel_refresh(mode, window, full_mask, keep_awake, &refresh_ms);
    if (status == STATUS_OK) {
        put_le32(out, refresh_ms);
        put_le16(out + 4, panel_state.partial_count);
        put_le16(out + 6, ((uint16_t)panel_state.temp_raw[0] << 8) | panel_state.temp_raw[1]);
        *size = 8;
    }
    return status;
}

static Status refresh_region(const Request *request, uint8_t *out, uint16_t *size)
{
    const uint32_t *args = request->args;
    if (args[0] > args[1] || args[1] >= PANEL_COL_BYTES
        || args[2] > args[3] || args[3] >= PANEL_ROWS) {
        return STATUS_ERR_BAD_ARG;
    }
    PanelWindow window = {args[0], args[1], args[2], args[3]};
    if (request->op == OP_REGION_REFRESH) {
        bool flag = (request->extra[0] & 1) != 0;
        return refresh(OP_REGION_REFRESH, &window, false, flag, out, size);
    }
    bool full_mask = (request->extra[0] & 1) != 0;
    bool keep_awake = (request->extra[0] & 2) != 0;
    return refresh(OP_PARTIAL_BW_REFRESH, &window, full_mask, keep_awake, out, size);
}

static Status clear_screen(uint32_t color, uint32_t flags, uint8_t *out, uint16_t *size)
{
    if (color > 2) {
        return STATUS_ERR_BAD_ARG;
    }
    for (unsigned int i = 0; i < PLANE_SIZE; ++i) {
        FB_CURR[i] = color == 1 ? 0xff : 0;
        FB_CURR[PLANE_SIZE + i] = color == 2 ? 0xff : 0;
    }
    uint8_t mode = color != 2 && (flags & 1) ? OP_FAST_BW_FULL : OP_FULL_REFRESH;
    return refresh(mode, &full_window, true, flags & 2, out, size);
}

static Status load_slot(const uint32_t *args, uint8_t *out, uint16_t *size)
{
    if (args[1] > 3 || args[2] > 1) {
        return STATUS_ERR_BAD_ARG;
    }
    Status status = slot_load(args[0]);
    if (status != STATUS_OK || args[1] == 0) {
        return status;
    }
    uint8_t mode = args[1] == 1 ? OP_FULL_REFRESH : OP_FAST_BW_FULL;
    return refresh(mode, &full_window, args[1] == 2, args[2], out, size);
}

static Status execute(const Request *request, uint8_t expected_doorbell,
                      uint8_t *out, uint16_t *size)
{
    if (!request_crc_valid(request) || *MAILBOX_DOORBELL != expected_doorbell) {
        return STATUS_ERR_CRC;
    }
    const uint32_t *args = request->args;

#if RAM_ONLY_SAFE
    if (request->op == OP_SLOT_SAVE || request->op == OP_SLOT_ERASE || request->op == OP_CONFIG_SET) {
        return STATUS_RAM_SAFE_MODE;
    }
#endif
    switch (request->op) {
    case OP_PING:
        info_payload(out);
        *size = 28;
        return STATUS_OK;
    case OP_FULL_REFRESH:
    case OP_CLEAN_REFRESH:
        return refresh(request->op, &full_window, false, args[0] & 1, out, size);
    case OP_REGION_REFRESH:
    case OP_PARTIAL_BW_REFRESH:
        return refresh_region(request, out, size);
    case OP_FAST_BW_FULL: {
        bool full_mask = (args[0] & 1) != 0;
        bool keep_awake = (args[0] & 2) != 0;
        return refresh(OP_FAST_BW_FULL, &full_window, full_mask, keep_awake, out, size);
    }
    case OP_CLEAR_SCREEN:
        return clear_screen(args[0], args[1], out, size);
    case OP_SET_LUT:
        return panel_set_lut(args[0], args[1]);
    case OP_PANEL_SLEEP:
        panel_sleep();
        return STATUS_OK;
    case OP_PANEL_WAKE: {
        Status status = panel_wake();
        put_le16(out, ((uint16_t)panel_state.temp_raw[0] << 8) | panel_state.temp_raw[1]);
        *size = 2;
        return status;
    }
    case OP_INSPECT_PANEL:
        *size = 75;
        return panel_inspect(out);
    case OP_SET_LED:
        led_state = led_set(args[0]);
        out[0] = led_state;
        *size = 1;
        return STATUS_OK;
    case OP_FLASH_READ:
        if (args[1] > 256) {
            return STATUS_ERR_BAD_ARG;
        }
        *size = args[1];
        return flash_read(args[0], out, args[1]);
    case OP_SLOT_LIST:
        *size = SLOT_LIST_SIZE;
        return slot_list(out);
    case OP_SLOT_LOAD:
        return load_slot(args, out, size);
    case OP_CONFIG_GET:
        config_get(&config);
        for (unsigned int i = 0; i < sizeof(config); ++i) {
            out[i] = ((const uint8_t *)&config)[i];
        }
        *size = sizeof(config);
        return STATUS_OK;
#if !RAM_ONLY_SAFE
    case OP_SLOT_SAVE:
        return slot_save(args[0], args[1], request->extra);
    case OP_SLOT_ERASE:
        return slot_erase(args[0]);
    case OP_CONFIG_SET:
        return config_set(&config, args);
#endif
    case OP_REBOOT:
        return STATUS_OK;
    default:
        return STATUS_ERR_BAD_OP;
    }
}

int main(void)
{
    board_init();
    uint32_t prev_token = MAILBOX_RAM[1];
#if RAM_ONLY_SAFE
    uint32_t token = prev_token;
#else
    uint32_t token = 0;
#endif
    current_seq = MAILBOX_RAM[2];
    current_doorbell = *MAILBOX_DOORBELL;
    MAILBOX_RAM[0] = 0;
    panel_init();
    flash_identify();
    for (unsigned int i = 0; i < sizeof(chip_id); ++i) {
        chip_id[i] = reg_chip_id_byte(i);
    }
    config_get(&config);

    for (unsigned int i = 0; i < PLANE_SIZE; ++i) {
        FB_PREV_BW[i] = 0;
    }

    if (!token) {
        uint32_t seed = crc32_bytes(CRC32_INIT, chip_id, sizeof(chip_id));
        seed = crc32_bytes(seed, flash_identity.jedec, sizeof(flash_identity.jedec));
        seed = crc32_bytes(seed, &flash_identity.status, sizeof(flash_identity.status));
        seed = crc32_word(seed, prev_token);
        seed = crc32_bytes(seed, SCRATCH_RAM, 64);
        seed = crc32_bytes(seed, FB_CURR, 64);
        token = ~crc32_word(seed, SYS_TICK);
        if (!token || token == prev_token) {
            token = prev_token + 1;
            if (!token) {
                token = 1;
            }
        }
    }
    protocol_init(token);

#if !RAM_ONLY_SAFE
    if (config.boot_mode == 1 && slot_load(config.boot_slot) == STATUS_OK) {
        uint32_t refresh_ms;
        if (config.boot_refresh_mode == 0
            || panel_refresh(OP_FAST_BW_FULL, &full_window, true, false, &refresh_ms)
               == STATUS_ERR_PANEL_STATE) {
            panel_refresh(OP_FULL_REFRESH, &full_window, false, false, &refresh_ms);
        }
    }
#endif

    MAILBOX_RAM[1] = token;
    MAILBOX_RAM[0] = BOOT_MAGIC;
    delay_ms(50);
    uart_send_boot_marker();
    info_payload(SCRATCH_RAM);
    reply(current_seq, EVENT_BOOT, STATUS_OK, SCRATCH_RAM, 28);
    for (;;) {
        uptime_ms();
        uint8_t next_db = *MAILBOX_DOORBELL;
        if (next_db == current_doorbell) {
            continue;
        }
        current_doorbell = next_db;
        Request request;
        request_read(&request);
        current_seq = request.seq;
        uint16_t size = 0;
        Status status = execute(&request, next_db, SCRATCH_RAM, &size);
        reply(current_seq, request.op, status, SCRATCH_RAM, status == STATUS_OK ? size : 0);
        if (request.op == OP_REBOOT && status == STATUS_OK) {
            uart_flush();
            delay_ms(10);
            reg_pwdn_ctrl = FLD_PWDN_CTRL_REBOOT;
            for (;;) {}
        }
    }
}
