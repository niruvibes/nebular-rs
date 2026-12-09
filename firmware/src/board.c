#include "nebular.h"

#define LED_RED GPIO_PD2
#define LED_GREEN GPIO_PD3

static uint32_t uptime_reference;
static uint32_t uptime_ticks;

void delay_cycles(uint32_t cycles)
{
    while (cycles--) {
        __asm__ volatile("tnop");
    }
}

void delay_ms(uint32_t ms)
{
    uint32_t start = SYS_TICK;
    while ((uint32_t)(SYS_TICK - start) < ms * TICKS_PER_MS) {}
}

uint32_t uptime_ms(void)
{
    uint32_t now = SYS_TICK;
    while ((uint32_t)(now - uptime_reference) >= TICKS_PER_MS) {
        uptime_reference += TICKS_PER_MS;
        ++uptime_ticks;
    }
    return uptime_ticks;
}

void pin_write(unsigned int pin, bool high)
{
    uint8_t mask = pin & 0xff;
    if (high) {
        reg_gpio_out(pin) |= mask;
    } else {
        reg_gpio_out(pin) &= ~mask;
    }
}

void pin_output(unsigned int pin, bool high)
{
    uint8_t mask = pin & 0xff;
    pin_write(pin, high);
    reg_gpio_func(pin) |= mask;
    reg_gpio_oen(pin) &= ~mask;
}

uint8_t led_set(uint8_t state)
{
    pin_write(LED_RED, !(state & 1));
    pin_write(LED_GREEN, !(state & 2));
    return state & 3;
}

void board_init(void)
{
    reg_irq_en = 0;
    REG_ADDR32(0x60) = 0xff000000;
    REG_ADDR16(0x64) = 0xffff;
    WATCHDOG_DISABLE;
    REG_ADDR8(0xc20) = 0;

    reg_clk_sel = 0x86;
    REG_ADDR8(0x00b2) = 55;
    REG_ADDR8(0x00b3) = 0;

    reg_tmr0_capt = 0xffffffffu;
    reg_tmr0_tick = 0;
    reg_tmr_ctrl8 = FLD_TMR0_EN;
    uptime_reference = SYS_TICK;
    flash_wake();

    reg_rst0 |= FLD_RST0_UART;
    reg_rst0 &= ~FLD_RST0_UART;
    reg_uart_clk_div = 0x8003;
    reg_uart_ctrl0 = 12;
    reg_uart_ctrl2 = 0;
    reg_gpio_out(GPIO_PB1) = 2;
    reg_gpio_oen(GPIO_PB1) = 0xfd;
    reg_gpio_func(GPIO_PB1) = 0xfd;
    reg_gpio_config_func(GPIO_PB1) = (reg_gpio_config_func(GPIO_PB1) & 0xf3) | 4;

    pin_output(LED_RED, true);
    pin_output(LED_GREEN, true);
}
