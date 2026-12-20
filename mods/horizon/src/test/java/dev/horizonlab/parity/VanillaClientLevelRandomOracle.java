package dev.horizonlab.parity;

import java.io.PrintWriter;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.client.Camera;
import net.minecraft.client.Minecraft;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.renderer.GameRenderer;
import net.minecraft.client.resources.sounds.AbstractSoundInstance;
import net.minecraft.client.resources.sounds.Sound;
import net.minecraft.client.resources.sounds.SoundInstance;
import net.minecraft.client.sounds.SoundEngine;
import net.minecraft.client.sounds.SoundManager;
import net.minecraft.client.sounds.WeighedSoundEvents;
import net.minecraft.resources.Identifier;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.RandomSource;
import net.minecraft.world.level.Level;
import net.minecraft.world.phys.Vec3;

/** Resolve the real ClientLevel's sound against a two-entry pool, stopping before device playback. */
public final class VanillaClientLevelRandomOracle {
    /** 26.4 builds block sounds from data (block_sound_set), so the event has no static field. */
    static final net.minecraft.sounds.SoundEvent STONE_STEP =
        net.minecraft.sounds.SoundEvent.createVariableRangeEvent(Identifier.parse("minecraft:block.stone.step"));
    static final class Capture extends SoundManager {
        WeighedSoundEvents pool;
        SoundInstance last;

        Capture() { super(null); }

        @Override public WeighedSoundEvents getSoundEvent(Identifier id) {
            if (!id.equals(STONE_STEP.location())) throw new AssertionError(id);
            return pool;
        }

        @Override public SoundEngine.PlayResult play(SoundInstance sound) {
            sound.resolveAndSelectSound(this);
            last = sound;
            return SoundEngine.PlayResult.NOT_STARTED;
        }
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var capture = VanillaSoundRig.make(Capture.class);
        capture.pool = new WeighedSoundEvents(null);
        capture.pool.addSound(new Sound(Identifier.parse("minecraft:step/stone1"), r -> 1, r -> .75f,
            1, Sound.Type.FILE, false, false, 16));
        capture.pool.addSound(new Sound(Identifier.parse("minecraft:step/stone2"), r -> 1, r -> 1.25f,
            2, Sound.Type.FILE, false, false, 16));
        var mc = VanillaSoundRig.make(Minecraft.class);
        var renderer = VanillaSoundRig.make(GameRenderer.class);
        var camera = VanillaSoundRig.make(Camera.class);
        VanillaSoundRig.set(camera, Camera.class, "position", Vec3.ZERO);
        VanillaSoundRig.set(renderer, GameRenderer.class, "mainCamera", camera);
        VanillaSoundRig.set(mc, Minecraft.class, "gameRenderer", renderer);
        VanillaSoundRig.set(mc, Minecraft.class, "soundManager", capture);
        var level = VanillaSoundRig.make(ClientLevel.class);
        VanillaSoundRig.set(level, ClientLevel.class, "minecraft", mc);
        VanillaSoundRig.set(level, Level.class, "random", RandomSource.create(42));
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(args[0])))) {
            for (int i = 0; i < 8; i++) {
                int hook = level.getRandom().nextInt();
                float block = level.getRandom().nextFloat();
                level.playSeededSound(null, 1, 64, 1, net.minecraft.core.Holder.direct(STONE_STEP), SoundSource.BLOCKS, 1, 1, -17);
                level.playLocalSound(1, 64, 1, STONE_STEP, SoundSource.BLOCKS, 1, 1, false);
                var instance = capture.last;
                var random = (RandomSource) VanillaSoundRig.get(instance, AbstractSoundInstance.class, "random");
                out.printf("%d %08x %s %08x %d %d%n", hook, Float.floatToRawIntBits(block),
                    instance.getSound().getLocation(), Float.floatToRawIntBits(instance.getPitch()),
                    random.nextLong(), level.getRandom().nextLong());
            }
        }
    }
}
