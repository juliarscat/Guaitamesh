#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "esp_random.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "host/ble_hs.h"
#include "host/ble_sm.h"
#include "host/util/util.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "services/gap/ble_svc_gap.h"
#include "services/gatt/ble_svc_gatt.h"

/* Porta de la consola (src/logging.rs): mentre una API sèrie és activa, els
 * missatges de diagnòstic no s'escriuen a l'UART0 per no barrejar-se amb les
 * trames binàries. */
extern bool guaitamesh_log_enabled(void);
#define printf(...) do { if (guaitamesh_log_enabled()) printf(__VA_ARGS__); } while (0)

enum { MESHCORE = 1, MESHTASTIC = 2 };

static const ble_uuid128_t nus_service = BLE_UUID128_INIT(
    0x9e,0xca,0xdc,0x24,0x0e,0xe5,0xa9,0xe0,0x93,0xf3,0xa3,0xb5,0x01,0x00,0x40,0x6e);
static const ble_uuid128_t nus_rx = BLE_UUID128_INIT(
    0x9e,0xca,0xdc,0x24,0x0e,0xe5,0xa9,0xe0,0x93,0xf3,0xa3,0xb5,0x02,0x00,0x40,0x6e);
static const ble_uuid128_t nus_tx = BLE_UUID128_INIT(
    0x9e,0xca,0xdc,0x24,0x0e,0xe5,0xa9,0xe0,0x93,0xf3,0xa3,0xb5,0x03,0x00,0x40,0x6e);
static const ble_uuid128_t mesh_service = BLE_UUID128_INIT(
    0xfd,0xea,0x73,0xe2,0xca,0x5d,0xa8,0x9f,0x1f,0x46,0xa8,0x15,0x18,0xb2,0xa1,0x6b);
static const ble_uuid128_t mesh_to_radio = BLE_UUID128_INIT(
    0xe7,0x01,0x44,0x12,0x66,0x78,0xdd,0xa1,0xad,0x4d,0x9e,0x12,0xd2,0x76,0x5c,0xf7);
static const ble_uuid128_t mesh_from_radio = BLE_UUID128_INIT(
    0x02,0x00,0x12,0xac,0x42,0x02,0x78,0xb8,0xed,0x11,0x93,0x49,0x9e,0xe6,0x55,0x2c);
static const ble_uuid128_t mesh_from_num = BLE_UUID128_INIT(
    0x53,0x44,0xe3,0x47,0x75,0xaa,0x70,0xa6,0x66,0x4f,0x00,0xa8,0x8c,0xa1,0x9d,0xed);

static const ble_uuid128_t mesh_log_radio = BLE_UUID128_INIT(
    0x47,0x95,0xdf,0x8c,0xde,0xe9,0x44,0x99,0x23,0x44,0xe6,0x06,0x49,0x6e,0x3d,0x5a);
static const ble_uuid128_t mesh_legacy_log_radio = BLE_UUID128_INIT(
    0xe2,0xf2,0x1e,0xbe,0xc5,0x15,0xcf,0xaa,0x6b,0x43,0xfa,0x78,0x38,0xd2,0x6f,0x6c);

void ble_store_config_init(void);
extern bool guaitamesh_mt_config_request(const uint8_t *input, size_t length, uint32_t *nonce);
extern size_t guaitamesh_mt_config_frame(uint32_t node, uint32_t nonce, uint32_t index,
                                        uint8_t *output, size_t capacity);

extern bool guaitamesh_mt_to_radio(const uint8_t *input, size_t length, uint32_t node, uint32_t session);
extern void guaitamesh_mt_cancel(void);
extern size_t guaitamesh_mt_from_radio(uint32_t session, uint8_t *output, size_t capacity);

extern size_t guaitamesh_mc_command(const uint8_t *input, size_t length,
                                    uint8_t *output, size_t capacity);
extern void guaitamesh_mc_disconnect(void);
extern size_t guaitamesh_mc_contact_next(uint8_t *output, size_t capacity);
extern size_t guaitamesh_mc_push_next(uint8_t *output, size_t capacity);

static atomic_uint requested_mode;
static atomic_uint pairing_pin;
static atomic_uint live_meshtastic_session;
static atomic_bool meshcore_authenticated;
static atomic_uint meshcore_events;
static uint32_t session_counter;
static unsigned advertised_mode;
static uint16_t connection = BLE_HS_CONN_HANDLE_NONE;
static uint8_t own_address_type;
static uint16_t nus_handle, mesh_handle, from_num_handle, nus_tx_handle;
static uint32_t mesh_node, config_nonce, config_index, from_num;
static bool config_pending;
static bool synced;

// FromRadio frames can exceed one ATT response (iOS negotiates MTU 185). NimBLE
// calls the access callback again for every Read Blob and then drops `offset`
// bytes, without exposing the offset. The frame is therefore kept until the
// client has read a response shorter than MTU - 1, which ends a long read.
enum { MESH_FRAME_MAX = 512 };
static uint8_t mesh_request[MESH_FRAME_MAX];
static uint8_t from_radio_frame[MESH_FRAME_MAX];
static size_t from_radio_length, from_radio_served;
static bool from_radio_active;

static UBaseType_t host_stack_low = UINT32_MAX;

// Logs each new minimum of free NimBLE host stack, to check the margin on hardware.
static void report_host_stack(void)
{
    UBaseType_t free_bytes = uxTaskGetStackHighWaterMark(NULL);
    if (free_bytes < host_stack_low) {
        host_stack_low = free_bytes;
        printf("GuaitaMesh P8 | pila BLE lliure mínima=%u bytes\n", (unsigned)free_bytes);
    }
}

static void reset_from_radio(void)
{
    from_radio_active = false;
    from_radio_length = 0;
    from_radio_served = 0;
}
static struct ble_npl_event switch_event, advertise_event, forget_event;

static bool from_num_subscribed;
static struct ble_npl_event config_notify_event, tx_status_event, meshcore_event;
enum { MC_RX_READY = 1, MC_TX_OK = 2, MC_TX_ERROR = 4, MC_PUSH = 8 };

static int meshcore_notify(const uint8_t *bytes, size_t length)
{
    if (!atomic_load(&meshcore_authenticated) || atomic_load(&requested_mode) != MESHCORE ||
        ble_att_mtu(connection) < length + 3) {
        return BLE_HS_EINVAL;
    }
    struct os_mbuf *packet = ble_hs_mbuf_from_flat(bytes, length);
    return packet ? ble_gatts_notify_custom(connection, nus_tx_handle, packet) : BLE_HS_ENOMEM;
}

static struct ble_npl_event contact_event;

static void meshcore_contact_event(struct ble_npl_event *event)
{
    if (!atomic_load(&meshcore_authenticated) || atomic_load(&requested_mode) != MESHCORE) {
        return;
    }
    uint8_t contact[176];
    uint16_t mtu = ble_att_mtu(connection);
    size_t capacity = mtu > 3 ? mtu - 3 : 0;
    if (capacity > sizeof contact) capacity = sizeof contact;
    size_t length = guaitamesh_mc_contact_next(contact, capacity);
    if (length) meshcore_notify(contact, length);
}

static void meshcore_notify_events(struct ble_npl_event *event)
{
    unsigned flags = atomic_exchange(&meshcore_events, 0);
    if (flags & (MC_TX_OK | MC_TX_ERROR)) {
        const uint8_t status[2] = {1, 4};
        const uint8_t ok = 0;
        int rc = (flags & MC_TX_ERROR) ? meshcore_notify(status, sizeof status) : meshcore_notify(&ok, 1);
        printf("GuaitaMesh P8 | MeshCore resposta TX | estat=%d\n", rc);
    }
    if (flags & MC_RX_READY) {
        const uint8_t push = 0x83;
        int rc = meshcore_notify(&push, 1);
        printf("GuaitaMesh P8 | MeshCore avís missatge | estat=%d\n", rc);
    }
    if (flags & MC_PUSH) {
        uint8_t push[40];
        size_t length;
        while ((length = guaitamesh_mc_push_next(push, sizeof push)) != 0) {
            int rc = meshcore_notify(push, length);
            printf("GuaitaMesh P8 | MeshCore avís 0x%02x | estat=%d\n", push[0], rc);
        }
    }
}

static void notify_config(struct ble_npl_event *event)
{
    if (!from_num_subscribed || connection == BLE_HS_CONN_HANDLE_NONE ||
        atomic_load(&requested_mode) != MESHTASTIC) {
        return;
    }
    const uint8_t value[4] = {from_num, from_num >> 8, from_num >> 16, from_num >> 24};
    struct os_mbuf *packet = ble_hs_mbuf_from_flat(value, sizeof value);
    int rc = packet ? ble_gatts_notify_custom(connection, from_num_handle, packet) : BLE_HS_ENOMEM;
    printf("GuaitaMesh P8 | BLE Meshtastic avís FromNum | estat=%d\n", rc);
}

static void notify_tx_status(struct ble_npl_event *event)
{
    if (atomic_load(&live_meshtastic_session)) {
        ++from_num;
        notify_config(event);
    }
}

static const char *mode_name(unsigned mode)
{
    return mode == MESHCORE ? "MESHCORE" : "MESHTASTIC";
}

static int access_characteristic(uint16_t conn, uint16_t attr,
                                 struct ble_gatt_access_ctxt *ctx, void *arg)
{
    unsigned mode = (unsigned)(uintptr_t)arg;
    if (mode != atomic_load(&requested_mode) || mode != advertised_mode) {
        return BLE_ATT_ERR_UNLIKELY;
    }
    const ble_uuid_t *uuid = ctx->chr->uuid;
    if (ctx->op == BLE_GATT_ACCESS_OP_WRITE_CHR) {
        size_t length = OS_MBUF_PKTLEN(ctx->om);
        printf("GuaitaMesh P8 | BLE escriptura %s | bytes=%u\n",
               mode_name(mode), (unsigned)length);
        if (mode == MESHTASTIC) {
            uint32_t nonce;
            if (!length || length > sizeof mesh_request ||
                os_mbuf_copydata(ctx->om, 0, length, mesh_request) != 0) {
                return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
            }
            if (guaitamesh_mt_config_request(mesh_request, length, &nonce)) {
                config_index = 0;
                config_nonce = nonce;
                config_pending = true;
                reset_from_radio();
                ++from_num;
                ble_npl_eventq_put(nimble_port_get_dflt_eventq(), &config_notify_event);
                printf("GuaitaMesh P8 | BLE Meshtastic sincronització sol·licitada | nonce=%lu\n",
                       (unsigned long)config_nonce);
            } else if (guaitamesh_mt_to_radio(mesh_request, length, mesh_node,
                                              atomic_load(&live_meshtastic_session))) {
                ble_npl_eventq_put(nimble_port_get_dflt_eventq(), &tx_status_event);
            }
        } else if (atomic_load(&meshcore_authenticated)) {
            uint8_t command[176], reply[176];
            uint16_t mtu = ble_att_mtu(conn);
            if (!length || length > sizeof command ||
                os_mbuf_copydata(ctx->om, 0, length, command) != 0) {
                return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
            }
            size_t capacity = mtu > 3 ? mtu - 3 : 0;
            if (capacity > sizeof reply) capacity = sizeof reply;
            size_t size = guaitamesh_mc_command(command, length, reply, capacity);
            int rc = size ? meshcore_notify(reply, size) : 0;
            printf("GuaitaMesh P8 | MeshCore ordre=%u | resposta=%u | estat=%d\n",
                   command[0], size ? reply[0] : 255, rc);
            if (rc) return BLE_ATT_ERR_INSUFFICIENT_RES;
        }
        report_host_stack();
    } else if (ble_uuid_cmp(uuid, &mesh_from_num.u) == 0) {
        const uint8_t value[4] = {from_num, from_num >> 8, from_num >> 16, from_num >> 24};
        if (os_mbuf_append(ctx->om, value, sizeof value) != 0) {
            return BLE_ATT_ERR_INSUFFICIENT_RES;
        }
    } else if (ble_uuid_cmp(uuid, &mesh_from_radio.u) == 0) {
        uint16_t mtu = ble_att_mtu(conn);
        size_t chunk_max = mtu > 1 ? mtu - 1 : 0;
        if (!from_radio_active) {
            from_radio_length = 0;
            if (config_pending) {
                from_radio_length = guaitamesh_mt_config_frame(mesh_node, config_nonce, config_index,
                                                               from_radio_frame, sizeof from_radio_frame);
                if (!from_radio_length) {
                    config_pending = false;
                    printf("GuaitaMesh P8 | BLE Meshtastic sincronització finalitzada | nonce=%lu\n",
                           (unsigned long)config_nonce);
                } else {
                    ++config_index;
                    if (from_radio_frame[0] == (7u << 3)) { // FromRadio.config_complete_id.
                        config_pending = false;
                        printf("GuaitaMesh P8 | BLE Meshtastic sincronització finalitzada | nonce=%lu | parts=%lu\n",
                               (unsigned long)config_nonce, (unsigned long)config_index);
                    }
                }
            }
            if (!from_radio_length && !config_pending) {
                from_radio_length = guaitamesh_mt_from_radio(atomic_load(&live_meshtastic_session),
                                                             from_radio_frame, sizeof from_radio_frame);
            }
            from_radio_served = 0;
            from_radio_active = from_radio_length != 0;
        }
        if (from_radio_active) {
            if (os_mbuf_append(ctx->om, from_radio_frame, from_radio_length) != 0) {
                return BLE_ATT_ERR_INSUFFICIENT_RES;
            }
            size_t remaining = from_radio_length - from_radio_served;
            size_t chunk = remaining < chunk_max ? remaining : chunk_max;
            from_radio_served += chunk;
            if (chunk < chunk_max) {
                reset_from_radio();
            }
        }
    }
    return 0;
}

static const struct ble_gatt_chr_def nus_characteristics[] = {
    {.uuid = &nus_rx.u, .access_cb = access_characteristic, .arg = (void *)MESHCORE,
     .flags = BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_NO_RSP | BLE_GATT_CHR_F_WRITE_AUTHEN},
    {.uuid = &nus_tx.u, .access_cb = access_characteristic, .arg = (void *)MESHCORE,
     .val_handle = &nus_tx_handle,
     .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_NOTIFY | BLE_GATT_CHR_F_READ_AUTHEN},
    {0}
};

static const struct ble_gatt_chr_def mesh_characteristics[] = {
    {.uuid = &mesh_to_radio.u, .access_cb = access_characteristic, .arg = (void *)MESHTASTIC,
     .flags = BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_AUTHEN},
    {.uuid = &mesh_from_radio.u, .access_cb = access_characteristic, .arg = (void *)MESHTASTIC,
     .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_READ_AUTHEN},
    {.uuid = &mesh_from_num.u, .access_cb = access_characteristic, .arg = (void *)MESHTASTIC,
     .val_handle = &from_num_handle,
     .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_NOTIFY | BLE_GATT_CHR_F_READ_AUTHEN},
    {.uuid = &mesh_log_radio.u, .access_cb = access_characteristic, .arg = (void *)MESHTASTIC,
     .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_NOTIFY | BLE_GATT_CHR_F_READ_AUTHEN},
    {.uuid = &mesh_legacy_log_radio.u, .access_cb = access_characteristic, .arg = (void *)MESHTASTIC,
     .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_NOTIFY | BLE_GATT_CHR_F_READ_AUTHEN},
    {0}
};

static const struct ble_gatt_svc_def services[] = {
    {.type = BLE_GATT_SVC_TYPE_PRIMARY, .uuid = &nus_service.u, .characteristics = nus_characteristics},
    {.type = BLE_GATT_SVC_TYPE_PRIMARY, .uuid = &mesh_service.u, .characteristics = mesh_characteristics},
    {0}
};

static int gap_event(struct ble_gap_event *event, void *arg);

static void advertise(void)
{
    if (!synced || connection != BLE_HS_CONN_HANDLE_NONE || ble_gap_adv_active()) {
        return;
    }
    unsigned mode = atomic_load(&requested_mode);
    /* Cardputer ADV: noms propis, diferents dels del ThinkNode M5. L'app MeshCore
       només mostra els aparells que comencen per «MeshCore-». */
    const char *name = mode == MESHCORE ? "MeshCore-GuaitaCP" : "GuaitaMesh-CP";
    ble_uuid128_t uuid = mode == MESHCORE ? nus_service : mesh_service;
    struct ble_hs_adv_fields advertisement = {
        .flags = BLE_HS_ADV_F_DISC_GEN | BLE_HS_ADV_F_BREDR_UNSUP,
        .uuids128 = &uuid,
        .num_uuids128 = 1,
        .uuids128_is_complete = 1,
    };
    struct ble_hs_adv_fields scan_response = {
        .name = (const uint8_t *)name,
        .name_len = strlen(name),
        .name_is_complete = 1,
    };
    struct ble_gap_adv_params parameters = {
        .conn_mode = BLE_GAP_CONN_MODE_UND,
        .disc_mode = BLE_GAP_DISC_MODE_GEN,
    };

    int rc = ble_gatts_svc_set_visibility(nus_handle, mode == MESHCORE);
    if (!rc) rc = ble_gatts_svc_set_visibility(mesh_handle, mode == MESHTASTIC);
    if (!rc && advertised_mode != mode) {
        uint16_t first = nus_handle < mesh_handle ? nus_handle : mesh_handle;
        ble_svc_gatt_changed(first, UINT16_MAX);
    }
    if (!rc) rc = ble_svc_gap_device_name_set(name);
    if (!rc) rc = ble_gap_adv_set_fields(&advertisement);
    if (!rc) rc = ble_gap_adv_rsp_set_fields(&scan_response);
    if (!rc) rc = ble_gap_adv_start(own_address_type, NULL, BLE_HS_FOREVER, &parameters, gap_event, NULL);
    if (rc) {
        printf("GuaitaMesh P8 | BLE error anunci=%d\n", rc);
    } else {
        advertised_mode = mode;
        printf("GuaitaMesh P8 | BLE anunci %s\n", mode_name(mode));
    }
}

static void advertise_queued(struct ble_npl_event *event)
{
    advertise();
}

/* Esborra tots els vincles (des dels botons del M5). Es fa al fil de NimBLE. */
static void forget_bonds(struct ble_npl_event *event)
{
    (void)event;
    if (connection != BLE_HS_CONN_HANDLE_NONE) {
        ble_gap_terminate(connection, BLE_ERR_REM_USER_CONN_TERM);
    }
    int rc = ble_store_clear();
    printf("GuaitaMesh 2.0 | BLE vincles esborrats | rc=%d\n", rc);
}

static void switch_mode(struct ble_npl_event *event)
{
    if (!synced || advertised_mode == atomic_load(&requested_mode)) {
        return;
    }
    if (ble_gap_adv_active()) {
        int rc = ble_gap_adv_stop();
        if (rc && rc != BLE_HS_EALREADY) {
            printf("GuaitaMesh P8 | BLE error aturant anunci=%d\n", rc);
            return;
        }
        ble_npl_eventq_put(nimble_port_get_dflt_eventq(), &advertise_event);
        return;
    }
    if (connection != BLE_HS_CONN_HANDLE_NONE) {
        int rc = ble_gap_terminate(connection, BLE_ERR_REM_USER_CONN_TERM);
        if (rc && rc != BLE_HS_EALREADY) {
            printf("GuaitaMesh P8 | BLE error desconnexió=%d\n", rc);
        }
        return;
    }
    advertise();
}

static int gap_event(struct ble_gap_event *event, void *arg)
{
    switch (event->type) {
    case BLE_GAP_EVENT_CONNECT:
        if (event->connect.status == 0) {
            connection = event->connect.conn_handle;
            printf("GuaitaMesh P8 | BLE connectat %s\n", mode_name(advertised_mode));
            if (advertised_mode != atomic_load(&requested_mode)) {
                switch_mode(NULL);
            } else {
                int rc = ble_gap_security_initiate(connection);
                if (rc && rc != BLE_HS_EALREADY) {
                    printf("GuaitaMesh P8 | BLE error inici aparellament=%d\n", rc);
                }
            }
        } else {
            advertise();
        }
        break;
    case BLE_GAP_EVENT_DISCONNECT:
        atomic_store(&live_meshtastic_session, 0);
        atomic_store(&meshcore_authenticated, false);
        atomic_store(&meshcore_events, 0);
        guaitamesh_mt_cancel();
        guaitamesh_mc_disconnect();
        config_pending = false;
        reset_from_radio();
        from_num_subscribed = false;
        from_num = 0;
        atomic_store(&pairing_pin, 0);
        connection = BLE_HS_CONN_HANDLE_NONE;
        printf("GuaitaMesh P8 | BLE desconnectat | motiu=%d\n", event->disconnect.reason);
        advertise();
        break;
    case BLE_GAP_EVENT_ADV_COMPLETE:
        advertise();
        break;
    case BLE_GAP_EVENT_PASSKEY_ACTION: {
        if (event->passkey.params.action != BLE_SM_IOACT_DISP) {
            printf("GuaitaMesh P8 | BLE acció de PIN no admesa\n");
            return 0;
        }
        struct ble_sm_io input = {
            .action = BLE_SM_IOACT_DISP,
            .passkey = 100000u + esp_random() % 900000u,
        };
        atomic_store(&pairing_pin, input.passkey);
        int rc = ble_sm_inject_io(event->passkey.conn_handle, &input);
        if (rc) {
            atomic_store(&pairing_pin, 0);
            printf("GuaitaMesh P8 | BLE error PIN=%d\n", rc);
        } else {
            printf("GuaitaMesh P8 | BLE PIN a la pantalla\n");
        }
        break;
    }
    case BLE_GAP_EVENT_ENC_CHANGE: {
        atomic_store(&pairing_pin, 0);
        struct ble_gap_conn_desc desc;
        int rc = ble_gap_conn_find(event->enc_change.conn_handle, &desc);
        if (!event->enc_change.status && !rc && desc.sec_state.authenticated) {
            if (advertised_mode == MESHTASTIC && atomic_load(&requested_mode) == MESHTASTIC &&
                !atomic_load(&live_meshtastic_session)) {
                if (++session_counter == 0) ++session_counter;
                atomic_store(&live_meshtastic_session, session_counter);
            }
            if (advertised_mode == MESHCORE && atomic_load(&requested_mode) == MESHCORE &&
                desc.sec_state.encrypted) {
                atomic_store(&meshcore_authenticated, true);
            }
            printf("GuaitaMesh P8 | BLE aparellat %s | xifrat=%u | vincle=%u\n",
                   mode_name(advertised_mode), desc.sec_state.encrypted, desc.sec_state.bonded);
        } else {
            printf("GuaitaMesh P8 | BLE aparellament incomplet=%d\n", event->enc_change.status);
        }
        break;
    }
    case BLE_GAP_EVENT_NOTIFY_TX:
        if (event->notify_tx.attr_handle == nus_tx_handle && !event->notify_tx.status &&
            atomic_load(&meshcore_authenticated) && atomic_load(&requested_mode) == MESHCORE) {
            ble_npl_eventq_put(nimble_port_get_dflt_eventq(), &contact_event);
        }
        break;
    case BLE_GAP_EVENT_SUBSCRIBE:
        if (event->subscribe.attr_handle == from_num_handle) {
            from_num_subscribed = event->subscribe.cur_notify;
            if (from_num_subscribed && config_pending) {
                ble_npl_eventq_put(nimble_port_get_dflt_eventq(), &config_notify_event);
            }
        }
        printf("GuaitaMesh P8 | BLE subscripció %s | notificacions=%u\n",
               mode_name(advertised_mode), (unsigned)event->subscribe.cur_notify);
        break;
    default:
        break;
    }
    return 0;
}

static void host_sync(void)
{
    int rc = ble_hs_util_ensure_addr(0);
    if (!rc) rc = ble_hs_id_infer_auto(0, &own_address_type);
    if (!rc) rc = ble_gatts_find_svc(&nus_service.u, &nus_handle);
    if (!rc) rc = ble_gatts_find_svc(&mesh_service.u, &mesh_handle);
    if (rc) {
        printf("GuaitaMesh P8 | BLE error sincronització=%d\n", rc);
        return;
    }
    synced = true;
    advertise();
}

static void host_reset(int reason)
{
    synced = false;
    atomic_store(&live_meshtastic_session, 0);
    atomic_store(&meshcore_authenticated, false);
    atomic_store(&meshcore_events, 0);
    guaitamesh_mt_cancel();
    guaitamesh_mc_disconnect();
    config_pending = false;
    reset_from_radio();
    from_num_subscribed = false;
    from_num = 0;
    atomic_store(&pairing_pin, 0);
    connection = BLE_HS_CONN_HANDLE_NONE;
    printf("GuaitaMesh P8 | BLE reinici host=%d\n", reason);
}

static void host_task(void *arg)
{
    nimble_port_run();
    nimble_port_freertos_deinit();
}

int guaitamesh_ble_start(unsigned mode, uint32_t node)
{
    mesh_node = node;
    atomic_store(&requested_mode, mode);
    int rc = nimble_port_init();
    if (rc) return rc;
    rc = ble_att_set_preferred_mtu(512);
    if (rc) return rc;
    ble_svc_gap_init();
    ble_svc_gatt_init();
    rc = ble_gatts_count_cfg(services);
    if (!rc) rc = ble_gatts_add_svcs(services);
    if (rc) return rc;
    ble_npl_event_init(&switch_event, switch_mode, NULL);
    ble_npl_event_init(&advertise_event, advertise_queued, NULL);
    ble_npl_event_init(&forget_event, forget_bonds, NULL);
    ble_npl_event_init(&config_notify_event, notify_config, NULL);
    ble_npl_event_init(&tx_status_event, notify_tx_status, NULL);
    ble_npl_event_init(&meshcore_event, meshcore_notify_events, NULL);
    ble_npl_event_init(&contact_event, meshcore_contact_event, NULL);
    ble_hs_cfg.sync_cb = host_sync;
    ble_hs_cfg.reset_cb = host_reset;
    ble_hs_cfg.sm_io_cap = BLE_HS_IO_DISPLAY_ONLY;
    ble_hs_cfg.sm_bonding = 1;
    ble_hs_cfg.sm_mitm = 1;
    ble_hs_cfg.sm_sc = 1;
    ble_hs_cfg.sm_our_key_dist = BLE_SM_PAIR_KEY_DIST_ENC | BLE_SM_PAIR_KEY_DIST_ID;
    ble_hs_cfg.sm_their_key_dist = BLE_SM_PAIR_KEY_DIST_ENC | BLE_SM_PAIR_KEY_DIST_ID;
    ble_store_config_init();
    nimble_port_freertos_init(host_task);
    return 0;
}

void guaitamesh_ble_select(unsigned mode)
{
    atomic_store(&requested_mode, mode);
    atomic_store(&live_meshtastic_session, 0);
    atomic_store(&meshcore_authenticated, false);
    atomic_store(&meshcore_events, 0);
    guaitamesh_mt_cancel();
    guaitamesh_mc_disconnect();
    ble_npl_eventq_put(nimble_port_get_dflt_eventq(), &switch_event);
}


unsigned guaitamesh_ble_pairing_pin(void)
{
    return atomic_load(&pairing_pin);
}


unsigned guaitamesh_ble_meshtastic_session(void)
{
    return atomic_load(&live_meshtastic_session);
}

void guaitamesh_ble_notify_tx_status(void)
{
    ble_npl_eventq_put(nimble_port_get_dflt_eventq(), &tx_status_event);
}


bool guaitamesh_ble_meshcore_ready(void)
{
    return atomic_load(&meshcore_authenticated);
}

void guaitamesh_ble_meshcore_event(unsigned int flags)
{
    if (atomic_load(&meshcore_authenticated)) {
        atomic_fetch_or(&meshcore_events, flags);
        ble_npl_eventq_put(nimble_port_get_dflt_eventq(), &meshcore_event);
    }
}

bool guaitamesh_ble_connected(void)
{
    return connection != BLE_HS_CONN_HANDLE_NONE;
}

void guaitamesh_ble_forget_bonds(void)
{
    ble_npl_eventq_put(nimble_port_get_dflt_eventq(), &forget_event);
}
