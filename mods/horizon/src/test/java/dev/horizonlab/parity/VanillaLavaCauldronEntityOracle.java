package dev.horizonlab.parity;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.ExperienceOrb;
import net.minecraft.world.entity.item.FallingBlockEntity;
import net.minecraft.world.entity.vehicle.VehicleEntity;
import net.minecraft.world.entity.vehicle.boat.Boat;
import net.minecraft.world.entity.vehicle.minecart.Minecart;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.gamerules.GameRules;

/** Stationary block effects on actual vanilla entities, including refused hits. */
public final class VanillaLavaCauldronEntityOracle {
    public static void main(String[] args) throws Exception {
        var level = VanillaLavaCauldronItemOracle.level();
        level.rules.set(GameRules.ENTITY_DROPS, false, null);
        var health = ExperienceOrb.class.getDeclaredField("health");
        health.setAccessible(true);
        var rows = new ArrayList<String>();
        for (String line : Files.readAllLines(Path.of(args[0]))) {
            String[] f = line.split("\t");
            String mode = f[1];
            level.primary = (mode.equals("empty") ? Blocks.CAULDRON : Blocks.LAVA_CAULDRON).defaultBlockState();
            level.secondary = (mode.equals("pair") ? Blocks.LAVA_CAULDRON : Blocks.AIR).defaultBlockState();
            level.burns = 0;
            Entity entity = switch (f[0]) {
                case "experience_orb" -> new ExperienceOrb(EntityTypes.EXPERIENCE_ORB, level);
                case "falling_block" -> new FallingBlockEntity(EntityTypes.FALLING_BLOCK, level);
                case "oak_boat" -> new Boat(EntityTypes.OAK_BOAT, level, () -> Items.OAK_BOAT);
                case "minecart" -> new Minecart(EntityTypes.MINECART, level);
                default -> throw new IllegalArgumentException(line);
            };
            entity.setPos(Double.parseDouble(f[2]), Double.parseDouble(f[3]), 0.5);
            boolean rain = mode.equals("rain");
            if (mode.equals("immune") || mode.equals("long") || (rain && entity instanceof VehicleEntity)) {
                entity.setInvulnerableTime(20);
            }
            if (mode.equals("long")) entity.setRemainingFireTicks(420);
            entity.setSilent(mode.equals("silent"));
            entity.setTicksFrozen(33);
            // AbstractBoat.tick runs two passes. OldMinecartBehavior.tick runs
            // one after the one in AbstractMinecart.move, even on the first tick.
            int passes = entity instanceof VehicleEntity ? 2 : 1;
            for (int pass = 0; pass < passes && !entity.isRemoved(); pass++) {
                VanillaLavaCauldronItemOracle.apply(level, entity);
                // Entity.applyEffectsFromBlocks ends the pass by testing for
                // rain at the feet or box top. The exposed sky starts at y=1.
                if (rain && entity.getBoundingBox().maxY >= 1) entity.clearFire();
            }
            if (rain && entity instanceof ExperienceOrb) level.primary = Blocks.AIR.defaultBlockState();
            if (mode.equals("afterburn") || (rain && entity instanceof ExperienceOrb)) {
                // Next baseTick: isInLava is false for a cauldron.
                int fire = entity.getRemainingFireTicks();
                if (fire > 0 && fire % 20 == 0) entity.hurtServer(level, level.damage.onFire(), 1);
                if (fire > 0) entity.setRemainingFireTicks(fire - 1);
                if (!entity.isRemoved()) VanillaLavaCauldronItemOracle.apply(level, entity);
            }
            int value = entity instanceof ExperienceOrb ? health.getInt(entity)
                : entity instanceof VehicleEntity vehicle ? (int) vehicle.getDamage() : 0;
            String state = entity.isRemoved() ? "removed" : value + "," + entity.getRemainingFireTicks() + "," + entity.getTicksFrozen();
            rows.add(line + "\t" + state + "\t" + level.burns);
        }
        Files.write(Path.of(args[1]), rows);
    }
}
