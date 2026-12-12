#include "nebular.h"

#define PANEL_RESET GPIO_PD4
#define PANEL_DC GPIO_PD7
#define PANEL_BUSY GPIO_PA1
#define PANEL_CS GPIO_PB4
#define PANEL_CLK GPIO_PB5
#define PANEL_MOSI GPIO_PB6
#define PANEL_ENABLE GPIO_PC5
#define LUT_MAGIC 0x54554c4eu

const PanelWindow full_window = {0, PANEL_COL_BYTES - 1, 0, PANEL_ROWS - 1};
PanelState panel_state;

/* Four 56-byte SSD1685 tables, then FR and XON. 00 idles, 01 drives
 * white, and 10 drives black for 32 frames at 50 Hz. */
static const uint8_t masked_lut[LUT_SIZE] = {
    [0] = 1,       [1] = 32,         [5] = 1,
    [56] = 1,      [57] = 32 | 0x40, [61] = 1,
    [112] = 1,    [113] = 32 | 0x80, [117] = 1,
    [168] = 1,    [169] = 32,       [173] = 1,
    [224] = 2
};

static uint8_t custom_lut[LUT_SIZE];
static uint8_t border_control;
/* This survives a LUT selection change until a masked waveform is loaded. */
static bool otp_planes_valid;
static bool prev_bw_valid;

static void panel_byte(uint8_t value, bool data)
{
    pin_write(PANEL_DC, data);
    pin_write(PANEL_CS, false);
    for (unsigned int i = 0; i < 8; ++i) {
        pin_write(PANEL_CLK, false);
        pin_write(PANEL_MOSI, value & 0x80);
        delay_cycles(2);
        pin_write(PANEL_CLK, true);
        delay_cycles(2);
        value <<= 1;
    }
    pin_write(PANEL_CS, true);
}

static void cmd(uint8_t value)
{
    panel_byte(value, false);
}

static void dat(uint8_t value)
{
    panel_byte(value, true);
}

static void cmd_data(uint8_t command, uint8_t value)
{
    cmd(command);
    dat(value);
}

static uint8_t panel_read(void)
{
    uint8_t value = 0;
    uint8_t mask = PANEL_MOSI & 0xff;
    reg_gpio_oen(PANEL_MOSI) |= mask;
    analog_write(AREG_GPIO_PB_IE, analog_read(AREG_GPIO_PB_IE) | mask);
    pin_write(PANEL_DC, true);
    pin_write(PANEL_CS, false);
    for (unsigned int i = 0; i < 8; ++i) {
        pin_write(PANEL_CLK, false);
        delay_cycles(8);
        pin_write(PANEL_CLK, true);
        delay_cycles(8);
        value = (value << 1) | !!(reg_gpio_in(PANEL_MOSI) & mask);
    }
    pin_write(PANEL_CS, true);
    analog_write(AREG_GPIO_PB_IE, analog_read(AREG_GPIO_PB_IE) & (uint8_t)~mask);
    reg_gpio_oen(PANEL_MOSI) &= (uint8_t)~mask;
    return value;
}

static void read_register(uint8_t command, uint8_t *out, uint32_t size)
{
    cmd(command);
    while (size--) {
        *out++ = panel_read();
    }
}

static bool busy_level(void)
{
    return (reg_gpio_in(PANEL_BUSY) & (PANEL_BUSY & 0xff)) != 0;
}

static bool wait_idle(uint32_t start, uint32_t timeout_ms, bool observed_busy)
{
    while ((uint32_t)(SYS_TICK - start) < timeout_ms * TICKS_PER_MS) {
        if (busy_level()) {
            observed_busy = true;
        } else if (observed_busy) {
            return true;
        }
    }
    return false;
}

static void power_off(void)
{
    pin_write(PANEL_RESET, false);
    pin_write(PANEL_DC, false);
    pin_write(PANEL_CS, false);
    pin_write(PANEL_CLK, false);
    pin_write(PANEL_MOSI, false);
    pin_write(PANEL_ENABLE, true);
    panel_state.awake = 0;
    panel_state.partial_active = 0;
    otp_planes_valid = false;
}

void panel_init(void)
{
    pin_output(PANEL_ENABLE, true);
    border_control = 0x80;
    prev_bw_valid = false;
}

static Status factory_init(bool hardware_reset)
{
    if (!panel_state.awake || hardware_reset) {
        pin_output(PANEL_RESET, true);
        pin_output(PANEL_DC, true);
        pin_output(PANEL_CS, true);
        pin_output(PANEL_CLK, true);
        pin_output(PANEL_MOSI, false);
        reg_gpio_func(PANEL_BUSY) |= PANEL_BUSY & 0xff;
        reg_gpio_oen(PANEL_BUSY) |= PANEL_BUSY & 0xff;
        reg_gpio_pa_ie |= PANEL_BUSY & 0xff;
        pin_write(PANEL_ENABLE, false);
        delay_ms(10);
        pin_write(PANEL_RESET, false);
        delay_ms(10);
        pin_write(PANEL_RESET, true);
        delay_ms(20);
    }

    cmd(0x12);
    delay_ms(20);
    if (!wait_idle(SYS_TICK, 2000, true)) {
        power_off();
        return STATUS_ERR_TIMEOUT;
    }
    cmd_data(0x3c, 0x05);
    cmd_data(0x18, 0x80);
    cmd_data(0x22, 0xb1);
    cmd(0x20);
    delay_ms(20);
    if (!wait_idle(SYS_TICK, 2000, true)) {
        power_off();
        return STATUS_ERR_TIMEOUT;
    }
    read_register(0x1b, panel_state.temp_raw, sizeof(panel_state.temp_raw));
    cmd_data(0x21, 0x08);
    dat(0x00);
    cmd_data(0x11, 0x03);
    panel_state.awake = 1;
    panel_state.partial_active = 0;
    otp_planes_valid = false;
    return STATUS_OK;
}

Status panel_wake(void)
{
    return factory_init(true);
}

void panel_sleep(void)
{
    if (panel_state.awake) {
        cmd_data(0x10, 0x01);
        delay_ms(10);
    }
    power_off();
}

static void select_window(const PanelWindow *window)
{
    cmd_data(0x11, 0x03);
    cmd_data(0x44, window->a + 1);
    dat(window->b + 1);
    cmd_data(0x45, window->c);
    dat(window->c >> 8);
    dat(window->d);
    dat(window->d >> 8);
    cmd_data(0x4e, window->a + 1);
    cmd_data(0x4f, window->c);
    dat(window->c >> 8);
}

Status panel_inspect(uint8_t *out)
{
    bool was_awake = panel_state.awake;
    if (!was_awake) {
        Status status = panel_wake();
        if (status != STATUS_OK) {
            return status;
        }
    }
    read_register(0x2d, out, 11);
    read_register(0x2e, out + 11, 30);
    read_register(0x1b, panel_state.temp_raw, sizeof(panel_state.temp_raw));
    put_le16(out + 41, ((uint16_t)panel_state.temp_raw[0] << 8) | panel_state.temp_raw[1]);
    select_window(&full_window);
    cmd_data(0x41, 0x00);
    cmd(0x27);
    panel_read(); /* The first byte is dummy data. */
    for (unsigned int i = 0; i < 32; ++i) {
        out[43 + i] = panel_read();
    }
    if (!was_awake) {
        panel_sleep();
    }
    return STATUS_OK;
}

Status panel_set_lut(uint32_t border, uint32_t source)
{
    if (border > 0xff || source > 1) {
        return STATUS_ERR_BAD_ARG;
    }
    if (source == 0) {
        if (get_le32(LUT_RAM + LUT_CRC_SIZE) != LUT_MAGIC
            || get_le32(LUT_RAM + LUT_CRC_SIZE + 4)
               != ~crc32_bytes(CRC32_INIT, LUT_RAM, LUT_CRC_SIZE)) {
            return STATUS_ERR_CRC;
        }
        for (unsigned int i = 0; i < LUT_SIZE; ++i) {
            custom_lut[i] = LUT_RAM[i];
        }
    }
    border_control = source == 1 && border == 0 ? 0x80 : border;
    panel_state.custom_lut_loaded = source == 0;
    panel_state.partial_active = 0;
    return STATUS_OK;
}

static void load_partial_lut(void)
{
    cmd_data(0x21, 0x00);
    dat(0x00);
    cmd_data(0x3c, border_control);
    cmd(0x32);
    const uint8_t *lut = panel_state.custom_lut_loaded ? custom_lut : masked_lut;
    for (unsigned int i = 0; i < LUT_SIZE; ++i) {
        dat(lut[i]);
    }
    panel_state.partial_active = 1;
    otp_planes_valid = false;
}

static void write_otp_plane(uint8_t command, const volatile uint8_t *plane,
                            const PanelWindow *window)
{
    select_window(window);
    cmd(command);
    for (unsigned int row = window->c; row <= window->d; ++row) {
        for (unsigned int col = window->a; col <= window->b; ++col) {
            dat(plane[row * PANEL_COL_BYTES + col]);
        }
    }
}

static void write_mask_plane(bool black, const PanelWindow *window, bool full_mask)
{
    select_window(&full_window);
    cmd(black ? 0x26 : 0x24);
    for (unsigned int row = 0; row < PANEL_ROWS; ++row) {
        for (unsigned int col = 0; col < PANEL_COL_BYTES; ++col) {
            uint8_t value = 0;
            if (row >= window->c && row <= window->d && col >= window->a && col <= window->b) {
                unsigned int offset = row * PANEL_COL_BYTES + col;
                uint8_t current = FB_CURR[offset];
                uint8_t mask = full_mask ? 0xff : (current ^ FB_PREV_BW[offset]);
                value = mask & (black ? current : (uint8_t)~current);
            }
            dat(value);
        }
    }
}

static void remember_bw(const PanelWindow *window)
{
    for (unsigned int row = window->c; row <= window->d; ++row) {
        for (unsigned int col = window->a; col <= window->b; ++col) {
            unsigned int offset = row * PANEL_COL_BYTES + col;
            FB_PREV_BW[offset] = FB_CURR[offset];
        }
    }
}

Status panel_refresh(uint8_t mode, const PanelWindow *window, bool full_mask,
                     bool keep_awake, uint32_t *refresh_ms)
{
    bool partial = mode == OP_PARTIAL_BW_REFRESH || mode == OP_FAST_BW_FULL;
    if (partial) {
        if (!full_mask && !prev_bw_valid) {
            return STATUS_ERR_PANEL_STATE;
        }
        const volatile uint8_t *red = FB_CURR + PLANE_SIZE;
        for (unsigned int row = window->c; row <= window->d; ++row) {
            for (unsigned int col = window->a; col <= window->b; ++col) {
                if (red[row * PANEL_COL_BYTES + col]) {
                    return STATUS_ERR_PANEL_STATE;
                }
            }
        }
    }
    bool restore_planes = !partial && (mode != OP_REGION_REFRESH || !otp_planes_valid);
    if (!panel_state.awake || restore_planes) {
        Status status = factory_init(false);
        if (status != STATUS_OK) {
            return status;
        }
    }
    if (partial) {
        if (!panel_state.partial_active) {
            load_partial_lut();
        }
        write_mask_plane(false, window, full_mask);
        write_mask_plane(true, window, full_mask);
    } else {
        if (restore_planes) {
            write_otp_plane(0x24, FB_CURR, &full_window);
            write_otp_plane(0x26, FB_CURR + PLANE_SIZE, &full_window);
        } else if (mode == OP_REGION_REFRESH) {
            write_otp_plane(0x24, FB_CURR, window);
            write_otp_plane(0x26, FB_CURR + PLANE_SIZE, window);
        }
    }
    refresh_started(mode);
    uint32_t start_ms = uptime_ms();
    cmd_data(0x22, 0xc7);
    cmd(0x20);
    uint32_t start = SYS_TICK;
    if (!wait_idle(start, 45000, false)) {
        prev_bw_valid = false;
        power_off();
        return STATUS_ERR_TIMEOUT;
    }
    *refresh_ms = uptime_ms() - start_ms;
    remember_bw(restore_planes ? &full_window : window);
    if (!partial || (full_mask && window->a == 0 && window->b == PANEL_COL_BYTES - 1
                     && window->c == 0 && window->d == PANEL_ROWS - 1)) {
        prev_bw_valid = true;
    }
    if (partial) {
        if (panel_state.partial_count < 0xffff) {
            ++panel_state.partial_count;
        }
    } else {
        panel_state.partial_active = 0;
        panel_state.partial_count = 0;
        otp_planes_valid = true;
    }
    if (!keep_awake) {
        panel_sleep();
    }
    return STATUS_OK;
}
