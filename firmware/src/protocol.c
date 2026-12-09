#include "nebular.h"

static uint8_t tx_index;
static uint32_t session_token;
static const uint8_t packet_magic[] = {'N', 'E', 'B', '1'};
static const uint8_t boot_marker[] = {'N', 'E', 'B', 'F', 'W', '1', '\r', '\n'};

static uint32_t crc_byte(uint32_t crc, uint8_t byte)
{
    crc ^= byte;
    for (unsigned int i = 0; i < 8; ++i) {
        crc = (crc >> 1) ^ ((crc & 1) ? 0xedb88320u : 0);
    }
    return crc;
}

uint32_t crc32_word(uint32_t crc, uint32_t value)
{
    for (unsigned int i = 0; i < 4; ++i) {
        crc = crc_byte(crc, value);
        value >>= 8;
    }
    return crc;
}

uint32_t crc32_bytes(uint32_t crc, const volatile uint8_t *data, uint32_t size)
{
    while (size--) {
        crc = crc_byte(crc, *data++);
    }
    return crc;
}

void put_le16(uint8_t *out, uint16_t value)
{
    out[0] = value;
    out[1] = value >> 8;
}

void put_le32(uint8_t *out, uint32_t value)
{
    put_le16(out, value);
    put_le16(out + 2, value >> 16);
}

uint32_t get_le32(const volatile uint8_t *data)
{
    return (uint32_t)data[0] | ((uint32_t)data[1] << 8)
           | ((uint32_t)data[2] << 16) | ((uint32_t)data[3] << 24);
}

static void uart_tx(uint8_t byte)
{
    while ((reg_uart_buf_cnt >> 4) > 7) {}
    reg_uart_data_buf(tx_index) = byte;
    tx_index = (tx_index + 1) & 3;
}

void uart_flush(void)
{
    while (!(reg_uart_status1 & FLD_UART_TX_DONE)) {}
}

void uart_send_boot_marker(void)
{
    for (unsigned int i = 0; i < sizeof(boot_marker); ++i) {
        uart_tx(boot_marker[i]);
    }
}

void protocol_init(uint32_t token)
{
    session_token = token;
}

void reply(uint32_t seq, uint16_t op, Status status, const uint8_t *data, uint16_t size)
{
    uint8_t header[16];
    put_le32(header, session_token);
    put_le32(header + 4, seq);
    put_le16(header + 8, op);
    put_le16(header + 10, status);
    put_le16(header + 12, size);
    put_le16(header + 14, 0);

    uint32_t crc = crc32_bytes(CRC32_INIT, header, sizeof(header));
    crc = ~crc32_bytes(crc, data, size);
    for (unsigned int i = 0; i < sizeof(packet_magic); ++i) {
        uart_tx(packet_magic[i]);
    }
    for (unsigned int i = 0; i < sizeof(header); ++i) {
        uart_tx(header[i]);
    }
    for (unsigned int i = 0; i < size; ++i) {
        uart_tx(data[i]);
    }
    for (unsigned int i = 0; i < 4; ++i) {
        uart_tx(crc);
        crc >>= 8;
    }
}

void request_read(Request *request, uint32_t seq)
{
    request->seq = seq;
    request->op = MAILBOX_RAM[3];
    for (unsigned int i = 0; i < 4; ++i) {
        request->args[i] = MAILBOX_RAM[4 + i];
    }
    request->crc = MAILBOX_RAM[8];
    for (unsigned int i = 0; i < 8; ++i) {
        put_le32(request->extra + 4 * i, MAILBOX_RAM[9 + i]);
    }
}

bool request_crc_valid(const Request *request)
{
    uint32_t crc = crc32_word(CRC32_INIT, request->op);
    for (unsigned int i = 0; i < 4; ++i) {
        crc = crc32_word(crc, request->args[i]);
    }
    if ((request->op >= OP_FULL_REFRESH && request->op <= OP_CLEAN_REFRESH)
        || request->op == OP_SLOT_SAVE) {
        crc = crc32_bytes(crc, FB_CURR, FRAME_SIZE);
    }
    if (request->op == OP_SET_LUT && request->args[1] == 0) {
        crc = crc32_bytes(crc, LUT_RAM, LUT_CRC_SIZE);
    }
    if (request->op == OP_SLOT_SAVE) {
        crc = crc32_bytes(crc, request->extra, sizeof(request->extra));
    }
    return ~crc == request->crc;
}
