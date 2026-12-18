#include "Packet.h"
#include <cassert>
#include <cstring>
#include <fstream>
#include <iterator>
#include <vector>

int main(int argc, char **argv) {
    assert(argc == 2);
    std::ifstream input(argv[1], std::ios::binary);
    std::vector<uint8_t> expected((std::istreambuf_iterator<char>(input)), {});
    assert(expected.size() > 2 && expected.size() <= 134);

    mesh::Packet packet;
    packet.header = (PAYLOAD_TYPE_ADVERT << PH_TYPE_SHIFT) | ROUTE_TYPE_FLOOD;
    packet.payload_len = expected.size() - 2;
    std::memcpy(packet.payload, expected.data() + 2, packet.payload_len);
    uint8_t bytes[MAX_TRANS_UNIT] = {};
    assert(packet.writeTo(bytes) == expected.size());
    assert(std::memcmp(bytes, expected.data(), expected.size()) == 0);

    const uint8_t transport[] = {0x17, 0x34, 0x12, 0x78, 0x56, 0x42, 0xab, 0xcd, 0xef, 0x01, 0x02};
    mesh::Packet routed;
    routed.header = (PAYLOAD_TYPE_GRP_TXT << PH_TYPE_SHIFT) | ROUTE_TYPE_TRANSPORT_DIRECT;
    routed.transport_codes[0] = 0x1234;
    routed.transport_codes[1] = 0x5678;
    routed.setPathHashSizeAndCount(2, 2);
    std::memcpy(routed.path, transport + 6, 4);
    routed.payload[0] = 0x02;
    routed.payload_len = 1;
    assert(routed.writeTo(bytes) == sizeof(transport));
    assert(std::memcmp(bytes, transport, sizeof(transport)) == 0);
}
