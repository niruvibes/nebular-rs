#include "nebular.h"

enum {
    PAGE_SIZE = 0x100,
    SECTOR_SIZE = 0x1000,
    CONFIG_ADDRESS = 0x0f000,
    SLOT_BASE = 0x10000,
    SLOT_SIZE = 0x6000,
    FLASH_WRITE_END = 0x78000
};

#define SLOT_MAGIC 0x544c534eu   /* NSLT */
#define CONFIG_MAGIC 0x4746434eu /* NCFG */

typedef struct {
    uint32_t magic;
    uint8_t flags;
    uint8_t reserved[3];
    uint32_t frame_crc;
    uint8_t name[SLOT_NAME_SIZE];
    uint8_t padding[16];
    uint32_t header_crc;
} SlotHeader;

typedef char slot_header_size_check[sizeof(SlotHeader) == 64 ? 1 : -1];
typedef char slot_layout_check[SLOT_BASE + SLOT_COUNT * SLOT_SIZE <= FLASH_WRITE_END
                               && sizeof(SlotHeader) + FRAME_SIZE <= SLOT_SIZE ? 1 : -1];

FlashIdentity flash_identity;

static bool spi_wait(void)
{
    for (unsigned int i = 0; i < 4096; ++i) {
        if (!(reg_mspi_ctrl & FLD_MSPI_BUSY)) {
            return true;
        }
    }
    return false;
}

static bool spi_tx(uint8_t value)
{
    reg_mspi_data = value;
    return spi_wait();
}

static bool spi_command(uint8_t command)
{
    reg_mspi_ctrl = 1;
    delay_cycles(100);
    reg_mspi_ctrl = 0;
    return spi_tx(command);
}

static bool spi_command_only(uint8_t command)
{
    bool ok = spi_command(command);
    reg_mspi_ctrl = 1;
    return ok;
}

static bool spi_receive(volatile uint8_t *data, uint32_t size)
{
    if (!spi_tx(0)) {
        return false;
    }
    reg_mspi_ctrl = 0x0a;
    while (size--) {
        if (!spi_wait()) {
            return false;
        }
        *data++ = reg_mspi_data;
    }
    return spi_wait();
}

static bool spi_read_register(uint8_t command, uint8_t *data, uint32_t size)
{
    bool ok = spi_command(command) && spi_receive(data, size);
    reg_mspi_ctrl = 1;
    return ok;
}

static bool spi_address(uint32_t address)
{
    return spi_tx(address >> 16) && spi_tx(address >> 8) && spi_tx(address);
}

void flash_wake(void)
{
    spi_command_only(0xab);
    delay_cycles(10000);
}

void flash_identify(void)
{
    spi_read_register(0x9f, flash_identity.jedec, 3);
    flash_identity.status = 0xff;
    spi_read_register(0x05, &flash_identity.status, 1);
}

Status flash_read(uint32_t address, volatile uint8_t *data, uint32_t size)
{
    if (!size || address >= FLASH_SIZE || size > FLASH_SIZE - address) {
        return STATUS_ERR_BAD_ARG;
    }
    bool ok = spi_command(0x03) && spi_address(address) && spi_receive(data, size);
    reg_mspi_ctrl = 1;
    return ok ? STATUS_OK : STATUS_ERR_FLASH;
}

static uint32_t slot_address(uint32_t slot)
{
    return SLOT_BASE + slot * SLOT_SIZE;
}

static bool header_valid(const SlotHeader *header)
{
    return header->magic == SLOT_MAGIC
           && header->header_crc
              == ~crc32_bytes(CRC32_INIT, (const uint8_t *)header,
                             __builtin_offsetof(SlotHeader, header_crc));
}

static Status frame_crc(uint32_t address, uint32_t *crc_out)
{
    uint8_t page[PAGE_SIZE];
    uint32_t crc = CRC32_INIT;
    for (uint32_t offset = 0; offset < FRAME_SIZE; offset += sizeof(page)) {
        uint32_t size = FRAME_SIZE - offset;
        if (size > sizeof(page)) {
            size = sizeof(page);
        }
        Status status = flash_read(address + offset, page, size);
        if (status != STATUS_OK) {
            return status;
        }
        crc = crc32_bytes(crc, page, size);
    }
    *crc_out = ~crc;
    return STATUS_OK;
}

Status slot_list(uint8_t *out)
{
    SlotHeader header;
    for (unsigned int slot = 0; slot < SLOT_COUNT; ++slot, out += 40) {
        Status status = flash_read(slot_address(slot), (uint8_t *)&header, sizeof(header));
        if (status != STATUS_OK) {
            return status;
        }
        for (unsigned int i = 0; i < 40; ++i) {
            out[i] = 0;
        }
        if (header_valid(&header)) {
            out[0] = 1;
            out[1] = header.flags;
            put_le32(out + 4, header.frame_crc);
            for (unsigned int i = 0; i < SLOT_NAME_SIZE; ++i) {
                out[8 + i] = header.name[i];
            }
        }
    }
    return STATUS_OK;
}

Status slot_load(uint32_t slot)
{
    if (slot >= SLOT_COUNT) {
        return STATUS_ERR_BAD_ARG;
    }
    uint32_t address = slot_address(slot);
    SlotHeader header;
    Status status = flash_read(address, (uint8_t *)&header, sizeof(header));
    if (status != STATUS_OK) {
        return status;
    }
    if (!header_valid(&header)) {
        return STATUS_ERR_SLOT_EMPTY;
    }

    /* Validate before overwriting the shared frame. */
    uint32_t crc;
    address += sizeof(header);
    status = frame_crc(address, &crc);
    if (status != STATUS_OK) {
        return status;
    }
    if (crc != header.frame_crc) {
        return STATUS_ERR_SLOT_EMPTY;
    }
    return flash_read(address, FB_CURR, FRAME_SIZE);
}

static uint32_t config_crc(const Config *config)
{
    return ~crc32_bytes(CRC32_INIT, (const uint8_t *)config, __builtin_offsetof(Config, crc));
}

static void config_init(Config *config, uint8_t mode, uint8_t slot, uint8_t refresh, uint8_t limit)
{
    config->magic = CONFIG_MAGIC;
    config->version = 1;
    config->boot_mode = mode;
    config->boot_slot = slot;
    config->boot_refresh_mode = refresh;
    config->auto_clean_limit = limit;
    for (unsigned int i = 0; i < sizeof(config->reserved); ++i) {
        config->reserved[i] = 0;
    }
    config->crc = config_crc(config);
}

void config_get(Config *config)
{
    if (flash_read(CONFIG_ADDRESS, (uint8_t *)config, sizeof(*config)) == STATUS_OK
        && config->magic == CONFIG_MAGIC && config->version == 1 && config->boot_mode <= 1
        && config->boot_slot < SLOT_COUNT && config->boot_refresh_mode <= 1
        && config->crc == config_crc(config)) {
        return;
    }
    config_init(config, 0, 0, 0, 0);
}

#if !RAM_ONLY_SAFE

static bool writable(uint32_t address, uint32_t size)
{
    return address >= CONFIG_ADDRESS && address < FLASH_WRITE_END
           && size && size <= FLASH_WRITE_END - address
           && flash_identity.jedec[0] == 0xeb && flash_identity.jedec[1] == 0x60
           && flash_identity.jedec[2] == 0x13;
}

static bool write_enable(void)
{
    uint8_t status;
    return spi_read_register(0x05, &status, 1) && !(status & 1)
           && spi_command_only(0x06)
           && spi_read_register(0x05, &status, 1) && (status & 3) == 2;
}

static bool write_finished(uint32_t timeout_ms)
{
    uint32_t start = SYS_TICK;
    do {
        uint8_t status;
        if (!spi_read_register(0x05, &status, 1)) {
            return false;
        }
        if (!(status & 1)) {
            return !(status & 2);
        }
    } while ((uint32_t)(SYS_TICK - start) < timeout_ms * TICKS_PER_MS);
    return false;
}

static bool erase_sector(uint32_t address)
{
    if ((address & (SECTOR_SIZE - 1)) || !writable(address, SECTOR_SIZE)) {
        return false;
    }
    bool ok = write_enable() && spi_command(0x20) && spi_address(address);
    reg_mspi_ctrl = 1;
    if (!ok || !write_finished(2000)) {
        spi_command_only(0x04);
        return false;
    }
    uint8_t page[PAGE_SIZE];
    for (unsigned int offset = 0; offset < SECTOR_SIZE; offset += sizeof(page)) {
        if (flash_read(address + offset, page, sizeof(page)) != STATUS_OK) {
            return false;
        }
        for (unsigned int i = 0; i < sizeof(page); ++i) {
            if (page[i] != 0xff) {
                return false;
            }
        }
    }
    return true;
}

static bool program_page(uint32_t address, const volatile uint8_t *data, uint32_t size)
{
    if (!writable(address, size) || size > PAGE_SIZE - (address & (PAGE_SIZE - 1))) {
        return false;
    }
    bool ok = write_enable() && spi_command(0x02) && spi_address(address);
    for (unsigned int i = 0; ok && i < size; ++i) {
        ok = spi_tx(data[i]);
    }
    reg_mspi_ctrl = 1;
    if (!ok || !write_finished(100)) {
        spi_command_only(0x04);
        return false;
    }
    return true;
}

static bool program_bytes(uint32_t address, const volatile uint8_t *data, uint32_t size)
{
    if (!writable(address, size)) {
        return false;
    }
    while (size) {
        uint32_t chunk = PAGE_SIZE - (address & (PAGE_SIZE - 1));
        if (chunk > size) {
            chunk = size;
        }
        if (!program_page(address, data, chunk)) {
            return false;
        }
        address += chunk;
        data += chunk;
        size -= chunk;
    }
    return true;
}

Status slot_save(uint32_t slot, uint32_t flags, const uint8_t *name)
{
    if (slot >= SLOT_COUNT || flags > 0xff) {
        return STATUS_ERR_BAD_ARG;
    }

    SlotHeader header;
    uint8_t *header_bytes = (uint8_t *)&header;
    for (unsigned int i = 0; i < sizeof(header); ++i) {
        header_bytes[i] = 0;
    }
    header.magic = SLOT_MAGIC;
    header.flags = flags;
    header.frame_crc = ~crc32_bytes(CRC32_INIT, FB_CURR, FRAME_SIZE);
    for (unsigned int i = 0; i < SLOT_NAME_SIZE; ++i) {
        header.name[i] = name[i];
    }
    header.header_crc = ~crc32_bytes(CRC32_INIT, header_bytes,
                                    __builtin_offsetof(SlotHeader, header_crc));

    uint32_t address = slot_address(slot);
    uint32_t frame_address = address + sizeof(header);
    uint32_t actual_crc;
    if (slot_erase(slot) != STATUS_OK || !program_bytes(frame_address, FB_CURR, FRAME_SIZE)
        || frame_crc(frame_address, &actual_crc) != STATUS_OK || actual_crc != header.frame_crc) {
        return STATUS_ERR_FLASH;
    }

    /* Commit the header only after the frame verifies. */
    uint8_t verify[sizeof(header)];
    if (!program_page(address, header_bytes, sizeof(header))
        || flash_read(address, verify, sizeof(verify)) != STATUS_OK) {
        return STATUS_ERR_FLASH;
    }
    for (unsigned int i = 0; i < sizeof(verify); ++i) {
        if (verify[i] != header_bytes[i]) {
            return STATUS_ERR_FLASH;
        }
    }
    return STATUS_OK;
}

Status slot_erase(uint32_t slot)
{
    if (slot >= SLOT_COUNT) {
        return STATUS_ERR_BAD_ARG;
    }
    uint32_t address = slot_address(slot);
    if (!writable(address, SLOT_SIZE)) {
        return STATUS_ERR_FLASH;
    }
    for (unsigned int offset = 0; offset < SLOT_SIZE; offset += SECTOR_SIZE) {
        if (!erase_sector(address + offset)) {
            return STATUS_ERR_FLASH;
        }
    }
    return STATUS_OK;
}

Status config_set(Config *config, const uint32_t *args)
{
    if (args[0] > 1 || args[1] >= SLOT_COUNT || args[2] > 1 || args[3] > 0xff) {
        return STATUS_ERR_BAD_ARG;
    }
    Config next;
    config_init(&next, args[0], args[1], args[2], args[3]);

    uint8_t verify[sizeof(next)];
    const uint8_t *data = (const uint8_t *)&next;
    if (!erase_sector(CONFIG_ADDRESS) || !program_page(CONFIG_ADDRESS, data, sizeof(next))
        || flash_read(CONFIG_ADDRESS, verify, sizeof(verify)) != STATUS_OK) {
        return STATUS_ERR_FLASH;
    }
    for (unsigned int i = 0; i < sizeof(verify); ++i) {
        if (verify[i] != data[i]) {
            return STATUS_ERR_FLASH;
        }
    }
    *config = next;
    return STATUS_OK;
}

#else

Status slot_save(uint32_t slot, uint32_t flags, const uint8_t *name)
{
    (void)slot;
    (void)flags;
    (void)name;
    return STATUS_RAM_SAFE_MODE;
}

Status slot_erase(uint32_t slot)
{
    (void)slot;
    return STATUS_RAM_SAFE_MODE;
}

Status config_set(Config *config, const uint32_t *args)
{
    (void)config;
    (void)args;
    return STATUS_RAM_SAFE_MODE;
}

#endif
