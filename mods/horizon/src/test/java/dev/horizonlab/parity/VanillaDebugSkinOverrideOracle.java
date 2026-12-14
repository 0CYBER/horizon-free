package dev.horizonlab.parity;

import net.minecraft.SharedConstants;

/**
 * `SharedConstants.DEBUG_DEFAULT_SKIN_OVERRIDE` for this JVM's system properties,
 * for tools/test_debug_skin_override_parity.py. The flag is a static final, so the
 * harness runs one JVM per case.
 */
public final class VanillaDebugSkinOverrideOracle {
    public static void main(String[] args) {
        SharedConstants.tryDetectVersion();
        System.out.println(SharedConstants.DEBUG_DEFAULT_SKIN_OVERRIDE);
    }
}
