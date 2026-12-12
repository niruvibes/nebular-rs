#ifndef TLSR8359_H
#define TLSR8359_H

#include <stdbool.h>
#include <stdint.h>

#define REG_ADDR8(offset) (*(volatile uint8_t *)(0x800000u + (offset)))
#define REG_ADDR16(offset) (*(volatile uint16_t *)(0x800000u + (offset)))
#define REG_ADDR32(offset) (*(volatile uint32_t *)(0x800000u + (offset)))

#define reg_mspi_data REG_ADDR8(0x0c)
#define reg_mspi_ctrl REG_ADDR8(0x0d)
#define FLD_MSPI_BUSY 0x10u

#define reg_rst0 REG_ADDR8(0x60)
#define reg_rst_clk REG_ADDR32(0x60)
#define reg_clk_en REG_ADDR16(0x64)
#define reg_clk_sel REG_ADDR8(0x66)
#define reg_pwdn_ctrl REG_ADDR8(0x6f)
#define reg_chip_id_byte(index) REG_ADDR8(0x7c + (index))
#define FLD_RST0_UART 0x04u
#define FLD_PWDN_CTRL_REBOOT 0x20u

#define reg_uart_data_buf(index) REG_ADDR8(0x90 + (index))
#define reg_uart_clk_div REG_ADDR16(0x94)
#define reg_uart_ctrl0 REG_ADDR16(0x96)
#define reg_uart_ctrl2 REG_ADDR16(0x98)
#define reg_uart_buf_cnt REG_ADDR8(0x9c)
#define reg_uart_status1 REG_ADDR8(0x9e)
#define FLD_UART_TX_DONE 0x01u

#define reg_swire_clk_div REG_ADDR8(0xb2)
#define reg_swire_id REG_ADDR8(0xb3)
#define reg_ana_addr REG_ADDR8(0xb8)
#define reg_ana_data REG_ADDR8(0xb9)
#define reg_ana_ctrl REG_ADDR8(0xba)
#define FLD_ANA_BUSY 0x01u
#define FLD_ANA_RW 0x20u
#define FLD_ANA_START 0x40u

#define AREG_GPIO_PB_IE 0xbdu

/* The high byte selects the port and the low byte is its pin mask. */
enum {
    GPIO_PA1 = 0x002,
    GPIO_PB1 = 0x102,
    GPIO_PB4 = 0x110,
    GPIO_PB5 = 0x120,
    GPIO_PB6 = 0x140,
    GPIO_PC5 = 0x220,
    GPIO_PD2 = 0x304,
    GPIO_PD3 = 0x308,
    GPIO_PD4 = 0x310,
    GPIO_PD7 = 0x380
};

#define GPIO_PORT_OFFSET(pin) (8u * ((pin) >> 8))
#define reg_gpio_in(pin) REG_ADDR8(0x580 + GPIO_PORT_OFFSET(pin))
#define reg_gpio_pa_ie REG_ADDR8(0x581)
#define reg_gpio_oen(pin) REG_ADDR8(0x582 + GPIO_PORT_OFFSET(pin))
#define reg_gpio_out(pin) REG_ADDR8(0x583 + GPIO_PORT_OFFSET(pin))
#define reg_gpio_func(pin) REG_ADDR8(0x586 + GPIO_PORT_OFFSET(pin))
#define reg_mux_func_b1 REG_ADDR8(0x5aa)

#define reg_tmr_ctrl REG_ADDR32(0x620)
#define reg_tmr_ctrl8 REG_ADDR8(0x620)
#define reg_tmr0_capt REG_ADDR32(0x624)
#define reg_tmr0_tick REG_ADDR32(0x630)
#define FLD_TMR0_EN 0x01u
#define FLD_TMR_WD_EN 0x00800000u
#define WATCHDOG_DISABLE (reg_tmr_ctrl &= ~FLD_TMR_WD_EN)

#define reg_irq_en REG_ADDR8(0x643)
#define reg_dma_chn_en REG_ADDR8(0xc20)

#endif
