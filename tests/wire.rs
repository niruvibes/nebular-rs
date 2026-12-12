use nebular_rs::{
    protocol::{
        InfoPayload, Op, PacketDecoder, ProgressEvent, RefreshResult, Status, temperature_c,
    },
    sws::encode_write,
};

#[test]
fn reference_sws_encoding() {
    let cases = [
        (
            0x602,
            "05",
            concat!(
                "80fe80fe8080fe80fefe",
                "fefefefefefefefefefe",
                "fefefefefefe8080fefe",
                "fefefefefefefe80fefe",
                "fefefefefefefefefefe",
                "fefefefefefe80fe80fe",
                "808080808080808080fe",
            ),
        ),
        (
            0x4a888,
            "78563412",
            concat!(
                "80fe80fe8080fe80fefe",
                "fefefefefefe80fefefe",
                "fe80fe80fe80fefefefe",
                "fe80fefefe80fefefefe",
                "fefefefefefefefefefe",
                "fefe80808080fefefefe",
                "fefe80fe80fe8080fefe",
                "fefefe8080fe80fefefe",
                "fefefefe80fefe80fefe",
                "808080808080808080fe",
            ),
        ),
        (
            0x60c,
            "2627",
            concat!(
                "80fe80fe8080fe80fefe",
                "fefefefefefefefefefe",
                "fefefefefefe8080fefe",
                "fefefefefe8080fefefe",
                "fefefefefefefefefefe",
                "fefefe80fefe8080fefe",
                "fefefe80fefe808080fe",
                "808080808080808080fe",
            ),
        ),
    ];
    for (address, data, expected) in cases {
        assert_eq!(
            encode_write(address, &hex::decode(data).unwrap()).unwrap(),
            hex::decode(expected).unwrap()
        );
    }
    assert!(encode_write(0x1000000, &[0]).is_err());
    assert!(encode_write(0, &[]).is_err());
}

fn packet(op: Op, status: u16, data: &[u8]) -> Vec<u8> {
    let mut bytes = b"NEB1".to_vec();
    bytes.extend(0xfedc_ba98_u32.to_le_bytes());
    bytes.extend(0x1234_5678_u32.to_le_bytes());
    bytes.extend((op as u16).to_le_bytes());
    bytes.extend(status.to_le_bytes());
    bytes.extend((data.len() as u16).to_le_bytes());
    bytes.extend([0, 0]);
    bytes.extend_from_slice(data);
    bytes.extend(crc32fast::hash(&bytes[4..]).to_le_bytes());
    bytes
}

#[test]
fn fragmented_packets_and_progress() {
    let mut decoder = PacketDecoder::default();
    decoder.push(b"noise\r\nNEBFW1\r\n");
    assert!(decoder.next_packet().is_none());
    let progress = packet(Op::Progress, 0, &[1, 4]);
    assert_eq!(&progress[progress.len() - 4..], &[0x58, 0xaa, 0x3b, 0x9c]);
    for byte in &progress[..progress.len() - 1] {
        decoder.push(&[*byte]);
        assert!(decoder.next_packet().is_none());
    }
    decoder.push(&progress[progress.len() - 1..]);
    let reply = decoder.next_packet().unwrap();
    assert_eq!((reply.token, reply.seq), (0xfedc_ba98, 0x1234_5678));
    assert_eq!(
        ProgressEvent::parse(&reply).unwrap(),
        ProgressEvent { stage: 1, mode: 4 }
    );
    assert!(decoder.next_packet().is_none());
}

#[test]
fn corrupted_and_overlength_candidates_resynchronize() {
    let mut invalid = packet(Op::Ping, 0, &[0; 28]);
    invalid[25] = 1;
    let mut over_length = packet(Op::Ping, 0, &[]);
    over_length[16..18].copy_from_slice(&29_u16.to_le_bytes());
    let mut decoder = PacketDecoder::default();
    let valid = packet(Op::FlashRead, 0, b"NEB1\0\x01");
    let error_reply = packet(Op::SlotLoad, 7, &[]);
    decoder.push(&[invalid, over_length, valid, error_reply].concat());
    assert_eq!(decoder.next_packet().unwrap().payload, b"NEB1\0\x01");
    assert_eq!(decoder.crc_errors, 1);
    let reply = decoder.next_packet().unwrap();
    assert_eq!(reply.status, Status::SlotEmpty);
    assert!(reply.check(Op::SlotLoad).is_err());
    assert!(decoder.next_packet().is_none());
}

#[test]
fn overlength_headers_are_rejected_at_each_opcode_limit() {
    for (op, max) in [
        (Op::Ping, 28),
        (Op::FullRefresh, 8),
        (Op::RegionRefresh, 8),
        (Op::PartialBwRefresh, 8),
        (Op::FastBwFull, 8),
        (Op::CleanRefresh, 8),
        (Op::ClearScreen, 8),
        (Op::SetLut, 0),
        (Op::PanelSleep, 0),
        (Op::PanelWake, 2),
        (Op::InspectPanel, 75),
        (Op::SetLed, 1),
        (Op::FlashRead, 256),
        (Op::SlotList, 640),
        (Op::SlotSave, 0),
        (Op::SlotLoad, 8),
        (Op::SlotErase, 0),
        (Op::ConfigGet, 16),
        (Op::ConfigSet, 0),
        (Op::Reboot, 0),
        (Op::Boot, 28),
        (Op::Progress, 2),
    ] {
        let mut decoder = PacketDecoder::default();
        decoder.push(&packet(op, 0, &vec![0; usize::from(max)]));
        assert_eq!(
            decoder.next_packet().unwrap().payload.len(),
            usize::from(max)
        );
        let mut overlength = packet(op, 0, &[]);
        overlength[16..18].copy_from_slice(&(max + 1_u16).to_le_bytes());
        decoder.push(&overlength[..20]);
        decoder.push(&packet(Op::PanelSleep, 0, &[]));
        assert_eq!(
            decoder.next_packet().unwrap().op,
            Op::PanelSleep as u16,
            "{op:?}"
        );
    }
}

#[test]
fn boot_info_and_refresh_payloads() {
    let info = [
        1, 2, 3, 1, 0, 2, 0x62, 0x55, 0xeb, 0x60, 0x13, 0x2c, 1, 1, 0x23, 1, 0x80, 0x1a, 3, 1, 1,
        9, 5, 0, 0xfa, 0xfe, 1, 2,
    ];
    let mut decoder = PacketDecoder::default();
    decoder.push(&packet(Op::Boot, 0, &info));
    let boot = decoder.next_packet().unwrap();
    boot.check(Op::Boot).unwrap();
    let info = InfoPayload::parse(&boot.payload).unwrap();
    assert_eq!((info.fw_major, info.fw_minor, info.fw_patch), (1, 2, 3));
    assert!(info.ram_safe() && info.panel_awake && info.partial_active && info.custom_lut_loaded);
    assert_eq!(info.chip_id, [0, 2, 0x62, 0x55]);
    assert_eq!(info.jedec, [0xeb, 0x60, 0x13]);
    assert_eq!(
        (info.partial_count, info.temp_raw, info.uptime_ms),
        (0x123, 0x1a80, 0x0201_fefa)
    );
    let result = RefreshResult::parse(&[0x47, 0x27, 0, 0, 8, 0, 0x80, 0xfe]).unwrap();
    assert_eq!((result.refresh_ms, result.partial_count), (10_055, 8));
    assert_eq!(temperature_c(result.temp_raw), -1.5);
    assert_eq!(temperature_c(info.temp_raw), 26.5);
    assert!(RefreshResult::parse(&[0; 7]).is_err());
    assert!(InfoPayload::parse(&[0; 27]).is_err());
}

#[test]
fn slot_list_maximum_payload_survives_streaming() {
    let mut decoder = PacketDecoder::default();
    let bytes = packet(Op::SlotList, 0, &[0x5a; 640]);
    for chunk in bytes[..bytes.len() - 1].chunks(27) {
        decoder.push(chunk);
        assert!(decoder.next_packet().is_none());
    }
    decoder.push(&bytes[bytes.len() - 1..]);
    assert_eq!(decoder.next_packet().unwrap().payload, [0x5a; 640]);
}
