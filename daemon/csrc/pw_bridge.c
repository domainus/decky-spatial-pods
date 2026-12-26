#include "pw_bridge.h"

#include <errno.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <pipewire/pipewire.h>
#include <spa/param/props.h>
#include <spa/pod/builder.h>

static const char* SPEAKER_PREFIXES[7] = {
    "spFL", "spFR", "spFC", "spRL", "spRR", "spSL", "spSR"
};

struct SpPwBridge {
    struct pw_thread_loop* loop;
    struct pw_context* context;
    struct pw_core* core;
    struct pw_registry* registry;
    struct spa_hook registry_listener;
    struct spa_hook core_listener;

    struct pw_node* target_node;
    struct spa_hook node_listener;
    char target_name[128];
    atomic_uint_fast32_t target_id;
    atomic_int connected;
};

static void on_node_removed(void* data) {
    SpPwBridge* b = (SpPwBridge*)data;
    if (b->target_node) {
        pw_proxy_destroy((struct pw_proxy*)b->target_node);
    }
}

static void on_node_destroy(void* data) {
    SpPwBridge* b = (SpPwBridge*)data;
    spa_hook_remove(&b->node_listener);
    b->target_node = NULL;
    atomic_store(&b->target_id, 0);
}

static const struct pw_proxy_events node_proxy_events = {
    PW_VERSION_PROXY_EVENTS,
    .destroy = on_node_destroy,
    .removed = on_node_removed,
};

static void on_registry_global(
    void* data,
    uint32_t id,
    uint32_t permissions,
    const char* type,
    uint32_t version,
    const struct spa_dict* props
) {
    SpPwBridge* b = (SpPwBridge*)data;
    if (!props || strcmp(type, PW_TYPE_INTERFACE_Node) != 0) {
        return;
    }

    const char* node_name = spa_dict_lookup(props, PW_KEY_NODE_NAME);
    if (!node_name || strcmp(node_name, b->target_name) != 0) {
        return;
    }

    if (b->target_node) {
        pw_proxy_destroy((struct pw_proxy*)b->target_node);
        b->target_node = NULL;
    }

    struct pw_node* node = pw_registry_bind(
        b->registry,
        id,
        PW_TYPE_INTERFACE_Node,
        PW_VERSION_NODE,
        0
    );
    if (!node) {
        return;
    }

    b->target_node = node;
    atomic_store(&b->target_id, id);
    pw_proxy_add_listener(
        (struct pw_proxy*)node,
        &b->node_listener,
        &node_proxy_events,
        b
    );
}

static void on_registry_global_remove(void* data, uint32_t id) {
    SpPwBridge* b = (SpPwBridge*)data;
    if (atomic_load(&b->target_id) == id && b->target_node) {
        pw_proxy_destroy((struct pw_proxy*)b->target_node);
    }
}

static const struct pw_registry_events registry_events = {
    PW_VERSION_REGISTRY_EVENTS,
    .global = on_registry_global,
    .global_remove = on_registry_global_remove,
};

static void on_core_error(
    void* data,
    uint32_t id,
    int seq,
    int res,
    const char* message
) {
    SpPwBridge* b = (SpPwBridge*)data;
    if (id == PW_ID_CORE && res == -EPIPE) {
        atomic_store(&b->connected, 0);
    }
}

static const struct pw_core_events core_events = {
    PW_VERSION_CORE_EVENTS,
    .error = on_core_error,
};

static atomic_int pw_initialized = 0;

SpPwBridge* sp_pw_new(const char* target_node_name) {
    if (!target_node_name || !target_node_name[0]) {
        return NULL;
    }

    int expected = 0;
    if (atomic_compare_exchange_strong(&pw_initialized, &expected, 1)) {
        pw_init(NULL, NULL);
    }

    SpPwBridge* b = (SpPwBridge*)calloc(1, sizeof(SpPwBridge));
    if (!b) {
        return NULL;
    }

    snprintf(b->target_name, sizeof(b->target_name), "%s", target_node_name);
    atomic_store(&b->target_id, 0);
    atomic_store(&b->connected, 0);

    b->loop = pw_thread_loop_new("spatialpods-pw", NULL);
    if (!b->loop) {
        free(b);
        return NULL;
    }

    b->context = pw_context_new(pw_thread_loop_get_loop(b->loop), NULL, 0);
    if (!b->context) {
        pw_thread_loop_destroy(b->loop);
        free(b);
        return NULL;
    }

    pw_thread_loop_lock(b->loop);
    if (pw_thread_loop_start(b->loop) < 0) {
        pw_thread_loop_unlock(b->loop);
        pw_context_destroy(b->context);
        pw_thread_loop_destroy(b->loop);
        free(b);
        return NULL;
    }

    b->core = pw_context_connect(b->context, NULL, 0);
    if (!b->core) {
        pw_thread_loop_unlock(b->loop);
        pw_thread_loop_stop(b->loop);
        pw_context_destroy(b->context);
        pw_thread_loop_destroy(b->loop);
        free(b);
        return NULL;
    }

    pw_core_add_listener(b->core, &b->core_listener, &core_events, b);
    b->registry = pw_core_get_registry(b->core, PW_VERSION_REGISTRY, 0);
    pw_registry_add_listener(b->registry, &b->registry_listener, &registry_events, b);
    atomic_store(&b->connected, 1);

    pw_thread_loop_unlock(b->loop);
    return b;
}

void sp_pw_free(SpPwBridge* b) {
    if (!b) {
        return;
    }

    if (b->loop) {
        pw_thread_loop_lock(b->loop);
        if (b->target_node) {
            pw_proxy_destroy((struct pw_proxy*)b->target_node);
            b->target_node = NULL;
        }
        if (b->registry) {
            spa_hook_remove(&b->registry_listener);
            pw_proxy_destroy((struct pw_proxy*)b->registry);
            b->registry = NULL;
        }
        if (b->core) {
            spa_hook_remove(&b->core_listener);
            pw_core_disconnect(b->core);
            b->core = NULL;
        }
        pw_thread_loop_unlock(b->loop);
        pw_thread_loop_stop(b->loop);
    }

    if (b->context) {
        pw_context_destroy(b->context);
    }
    if (b->loop) {
        pw_thread_loop_destroy(b->loop);
    }
    free(b);
}

uint32_t sp_pw_get_node_id(SpPwBridge* b) {
    if (!b) {
        return 0;
    }
    return (uint32_t)atomic_load(&b->target_id);
}

int sp_pw_is_connected(SpPwBridge* b) {
    if (!b) {
        return 0;
    }
    return atomic_load(&b->connected);
}

int sp_pw_update_speakers(
    SpPwBridge* b,
    const float az[7],
    const float el[7],
    float radius
) {
    if (!b || !b->loop || !atomic_load(&b->connected)) {
        return -ENOTCONN;
    }

    pw_thread_loop_lock(b->loop);
    if (!b->target_node) {
        pw_thread_loop_unlock(b->loop);
        return -ENOENT;
    }

    uint8_t buffer[2048];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
    struct spa_pod_frame obj_frame;
    struct spa_pod_frame struct_frame;

    spa_pod_builder_push_object(
        &builder,
        &obj_frame,
        SPA_TYPE_OBJECT_Props,
        SPA_PARAM_Props
    );
    spa_pod_builder_prop(&builder, SPA_PROP_params, 0);
    spa_pod_builder_push_struct(&builder, &struct_frame);

    char key_buf[32];
    for (int i = 0; i < 7; i++) {
        snprintf(key_buf, sizeof(key_buf), "%s:Azimuth", SPEAKER_PREFIXES[i]);
        spa_pod_builder_string(&builder, key_buf);
        spa_pod_builder_float(&builder, az[i]);

        snprintf(key_buf, sizeof(key_buf), "%s:Elevation", SPEAKER_PREFIXES[i]);
        spa_pod_builder_string(&builder, key_buf);
        spa_pod_builder_float(&builder, el[i]);

        if (radius > 0.0f) {
            snprintf(key_buf, sizeof(key_buf), "%s:Radius", SPEAKER_PREFIXES[i]);
            spa_pod_builder_string(&builder, key_buf);
            spa_pod_builder_float(&builder, radius);
        }
    }

    spa_pod_builder_pop(&builder, &struct_frame);
    const struct spa_pod* pod = spa_pod_builder_pop(&builder, &obj_frame);

    int res = pw_node_set_param(b->target_node, SPA_PARAM_Props, 0, pod);
    pw_thread_loop_unlock(b->loop);
    return res;
}

int sp_pw_update_ambience(
    SpPwBridge* b,
    float er_same,
    float er_cross
) {
    if (!b || !b->loop || !atomic_load(&b->connected)) {
        return -ENOTCONN;
    }

    pw_thread_loop_lock(b->loop);
    if (!b->target_node) {
        pw_thread_loop_unlock(b->loop);
        return -ENOENT;
    }

    uint8_t buffer[512];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
    struct spa_pod_frame obj_frame;
    struct spa_pod_frame struct_frame;

    spa_pod_builder_push_object(
        &builder,
        &obj_frame,
        SPA_TYPE_OBJECT_Props,
        SPA_PARAM_Props
    );
    spa_pod_builder_prop(&builder, SPA_PROP_params, 0);
    spa_pod_builder_push_struct(&builder, &struct_frame);

    spa_pod_builder_string(&builder, "outMixL:Gain 2");
    spa_pod_builder_float(&builder, er_same);
    spa_pod_builder_string(&builder, "outMixL:Gain 3");
    spa_pod_builder_float(&builder, er_cross);
    spa_pod_builder_string(&builder, "outMixR:Gain 2");
    spa_pod_builder_float(&builder, er_same);
    spa_pod_builder_string(&builder, "outMixR:Gain 3");
    spa_pod_builder_float(&builder, er_cross);

    spa_pod_builder_pop(&builder, &struct_frame);
    const struct spa_pod* pod = spa_pod_builder_pop(&builder, &obj_frame);

    int res = pw_node_set_param(b->target_node, SPA_PARAM_Props, 0, pod);
    pw_thread_loop_unlock(b->loop);
    return res;
}

int sp_pw_update_balance(
    SpPwBridge* b,
    float gain_l,
    float gain_r
) {
    if (!b || !b->loop || !atomic_load(&b->connected)) {
        return -ENOTCONN;
    }

    pw_thread_loop_lock(b->loop);
    if (!b->target_node) {
        pw_thread_loop_unlock(b->loop);
        return -ENOENT;
    }

    uint8_t buffer[256];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
    struct spa_pod_frame obj_frame;
    struct spa_pod_frame struct_frame;

    spa_pod_builder_push_object(
        &builder,
        &obj_frame,
        SPA_TYPE_OBJECT_Props,
        SPA_PARAM_Props
    );
    spa_pod_builder_prop(&builder, SPA_PROP_params, 0);
    spa_pod_builder_push_struct(&builder, &struct_frame);

    spa_pod_builder_string(&builder, "outMixL:Gain 1");
    spa_pod_builder_float(&builder, gain_l);
    spa_pod_builder_string(&builder, "outMixR:Gain 1");
    spa_pod_builder_float(&builder, gain_r);

    spa_pod_builder_pop(&builder, &struct_frame);
    const struct spa_pod* pod = spa_pod_builder_pop(&builder, &obj_frame);

    int res = pw_node_set_param(b->target_node, SPA_PARAM_Props, 0, pod);
    pw_thread_loop_unlock(b->loop);
    return res;
}

int sp_pw_update_eq_low(
    SpPwBridge* b,
    float low_db
) {
    if (!b || !b->loop || !atomic_load(&b->connected)) {
        return -ENOTCONN;
    }

    pw_thread_loop_lock(b->loop);
    if (!b->target_node) {
        pw_thread_loop_unlock(b->loop);
        return -ENOENT;
    }

    uint8_t buffer[256];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
    struct spa_pod_frame obj_frame;
    struct spa_pod_frame struct_frame;

    spa_pod_builder_push_object(
        &builder,
        &obj_frame,
        SPA_TYPE_OBJECT_Props,
        SPA_PARAM_Props
    );
    spa_pod_builder_prop(&builder, SPA_PROP_params, 0);
    spa_pod_builder_push_struct(&builder, &struct_frame);

    spa_pod_builder_string(&builder, "eqLowL:Gain");
    spa_pod_builder_float(&builder, low_db);
    spa_pod_builder_string(&builder, "eqLowR:Gain");
    spa_pod_builder_float(&builder, low_db);

    spa_pod_builder_pop(&builder, &struct_frame);
    const struct spa_pod* pod = spa_pod_builder_pop(&builder, &obj_frame);

    int res = pw_node_set_param(b->target_node, SPA_PARAM_Props, 0, pod);
    pw_thread_loop_unlock(b->loop);
    return res;
}
