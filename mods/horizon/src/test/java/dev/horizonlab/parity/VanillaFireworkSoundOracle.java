package dev.horizonlab.parity;

import static dev.horizonlab.parity.VanillaSoundRig.field;
import static dev.horizonlab.parity.VanillaSoundRig.make;

import it.unimi.dsi.fastutil.ints.IntList;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.client.Camera;
import net.minecraft.client.Minecraft;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.particle.FireworkParticles;
import net.minecraft.client.particle.Particle;
import net.minecraft.client.particle.ParticleEngine;
import net.minecraft.client.renderer.GameRenderer;
import net.minecraft.core.particles.ParticleOptions;
import net.minecraft.server.Bootstrap;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.sounds.SoundSource;
import net.minecraft.world.item.component.FireworkExplosion;
import net.minecraft.world.phys.Vec3;

/** Capture both playLocalSound calls from the pinned client's actual firework starter. */
public final class VanillaFireworkSoundOracle {
    static final class Level extends ClientLevel {
        List<String> sounds;
        Level() { super(null, null, null, null, 0, 0, null, false, 0L, 0); }

        @Override public void playLocalSound(double x, double y, double z, SoundEvent event,
                SoundSource source, float volume, float pitch, boolean delay) {
            sounds.add(event.location() + " " + source.getName());
        }
    }

    // Starter sets properties on each spark. The sparks themselves need no sprites or ticks.
    static final class Engine extends ParticleEngine {
        final Particle spark;
        Engine(ClientLevel level) throws Exception {
            super(level, null);
            spark = make(Class.forName("net.minecraft.client.particle.FireworkParticles$SparkParticle").asSubclass(Particle.class));
        }
        @Override public Particle createParticle(ParticleOptions type, double x, double y, double z,
                double dx, double dy, double dz) {
            return spark;
        }
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var mc = make(Minecraft.class);
        field(Minecraft.class, "instance").set(null, mc);
        var renderer = make(GameRenderer.class);
        field(Minecraft.class, "gameRenderer").set(mc, renderer);
        var camera = make(Camera.class);
        field(GameRenderer.class, "mainCamera").set(renderer, camera);
        field(Camera.class, "position").set(camera, Vec3.ZERO);
        var level = make(Level.class);
        level.sounds = new ArrayList<>();
        var engine = new Engine(level);
        for (int x : new int[]{4, 24}) {
            for (var shape : List.of(FireworkExplosion.Shape.SMALL_BALL, FireworkExplosion.Shape.LARGE_BALL)) {
                var explosion = new FireworkExplosion(shape, IntList.of(0xff0000), IntList.of(), false, true);
                var starter = new FireworkParticles.Starter(level, x, 5, 0, 0, 0, 0, engine, List.of(explosion), true);
                for (int tick = 0; tick < 20 && starter.isAlive(); tick++) starter.tick();
            }
        }
        Files.write(Path.of(args[0]), level.sounds);
    }
}
