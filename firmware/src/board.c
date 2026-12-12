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

/* TC32 GCC lowers unsigned division to this helper in freestanding builds. */
uint32_t __udivsi3(uint32_t dividend, uint32_t divisor)
{
    if (dividend < divisor) {
        return 0;
    }
    uint32_t quotient = 0;
    for (unsigned int bits = 32; bits != 0; --bits) {
        unsigned int shift = bits - 1;
        if ((dividend >> shift) >= divisor) {
            dividend -= divisor << shift;
            quotient |= 1u << shift;
        }
    }
    return quotient;
}

uint32_t uptime_ms(void)
{
    uint32_t now = SYS_TICK;
    uint32_t elapsed = (uint32_t)(now - uptime_reference) / TICKS_PER_MS;
    uptime_reference += elapsed * TICKS_PER_MS;
    uptime_ticks += elapsed;
    return uptime_ticks;
}

uint8_t analog_read(uint8_t addr)
{
    while (reg_ana_ctrl & FLD_ANA_BUSY) {}
    reg_ana_addr = addr;
    reg_ana_ctrl = FLD_ANA_START;
    while (reg_ana_ctrl & FLD_ANA_BUSY) {}
    uint8_t value = reg_ana_data;
    reg_ana_ctrl = 0;
    return value;
}

void analog_write(uint8_t addr, uint8_t value)
{
    while (reg_ana_ctrl & FLD_ANA_BUSY) {}
    reg_ana_addr = addr;
    reg_ana_data = value;
    reg_ana_ctrl = FLD_ANA_START | FLD_ANA_RW;
    while (reg_ana_ctrl & FLD_ANA_BUSY) {}
    reg_ana_ctrl = 0;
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
    reg_rst_clk = 0xff000000;
    reg_clk_en = 0xffff;
    WATCHDOG_DISABLE;
    reg_dma_chn_en = 0;

    reg_clk_sel = 0x86;
    reg_swire_clk_div = 55;
    reg_swire_id = 0;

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
    reg_mux_func_b1 = (reg_mux_func_b1 & 0xf3) | 4;

    pin_output(LED_RED, true);
    pin_output(LED_GREEN, true);
}
