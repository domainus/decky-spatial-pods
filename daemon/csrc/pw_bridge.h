#ifndef SPATIALPODS_PW_BRIDGE_H
#define SPATIALPODS_PW_BRIDGE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct SpPwBridge SpPwBridge;

SpPwBridge* sp_pw_new(const char* target_node_name);
void sp_pw_free(SpPwBridge* bridge);
uint32_t sp_pw_get_node_id(SpPwBridge* bridge);
int sp_pw_is_connected(SpPwBridge* bridge);

/*
 * Updates all 7 spatializer nodes (FL, FR, FC, RL, RR, SL, SR) in one
 * SPA_PARAM_Props call. Pass radius <= 0 to skip updating Radius.
 * Returns >= 0 on success, negative errno on failure.
 */
int sp_pw_update_speakers(
    SpPwBridge* bridge,
    const float az[7],
    const float el[7],
    float radius
);

/*
 * Updates virtual room early reflection wet gains live without restarting the filter-chain.
 */
int sp_pw_update_ambience(
    SpPwBridge* bridge,
    float er_same,
    float er_cross
);

/*
 * Updates left/right direct output mixer gains live without restarting the filter-chain.
 */
int sp_pw_update_balance(
    SpPwBridge* bridge,
    float gain_l,
    float gain_r
);

/*
 * Updates low-shelf bass EQ gain (dB) live on eqLowL/eqLowR without restarting the filter-chain.
 */
int sp_pw_update_eq_low(
    SpPwBridge* bridge,
    float low_db
);

#ifdef __cplusplus
}
#endif

#endif /* SPATIALPODS_PW_BRIDGE_H */
