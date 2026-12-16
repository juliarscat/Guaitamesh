/* Vector de referència del secret compartit MeshCore (b407b58, lib/ed25519).
 * Compilació: cc -I$MESHCORE/lib/ed25519 tests/reference_direct.c $MESHCORE/lib/ed25519/{fe,ge,sc,sha512,keypair,key_exchange}.c
 * Escriu a stdout els 32 bytes de ed25519_key_exchange(pub(B), prv(A)) i
 * comprova que coincideix amb el càlcul simètric. */
#include <stdio.h>
#include <string.h>
#include "ed_25519.h"

int main(void) {
    unsigned char seed_a[32], seed_b[32], pub_a[32], pub_b[32], prv_a[64], prv_b[64], ab[32], ba[32];
    memset(seed_a, 0x11, 32);
    memset(seed_b, 0x22, 32);
    ed25519_create_keypair(pub_a, prv_a, seed_a);
    ed25519_create_keypair(pub_b, prv_b, seed_b);
    ed25519_key_exchange(ab, pub_b, prv_a);
    ed25519_key_exchange(ba, pub_a, prv_b);
    if (memcmp(ab, ba, 32) != 0) return 1;
    fwrite(ab, 1, 32, stdout);
    return 0;
}
