package dev.horizonlab.parity;

import com.google.common.collect.ImmutableList;
import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.function.Predicate;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.animal.happyghast.HappyGhast;
import net.minecraft.world.entity.animal.pig.Pig;
import net.minecraft.world.entity.monster.Shulker;
import net.minecraft.world.entity.vehicle.boat.Boat;
import net.minecraft.world.entity.vehicle.minecart.Minecart;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.border.WorldBorder;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.VoxelShape;

/**
 * CollisionGetter.noCollision in empty terrain. Supply entity state and the spatial lookup.
 * EntityGetter.getEntityCollisions, canCollideWith, canBeCollidedWith, isPushable and vehicle
 * ancestry all run on the pinned game's own classes.
 */
public final class VanillaLevelNoCollisionOracle {
    private static final Vec3 TARGET = new Vec3(8.5, 64, 8.5);
    private static final Vec3 AWAY = new Vec3(3, 64, 5);
    private static final AABB QUERY = new AABB(8.4, 64.1, 8.4, 8.6, 64.3, 8.6);
    private static Object unsafe;
    private static java.lang.reflect.Method allocate;

    static final class Arena extends ServerLevel {
        Arena() { super(null, null, null, null, null, null, List.of(), false); }
        List<Entity> bodies;
        WorldBorder border;
        boolean client;
        boolean ticking;
        @Override public WorldBorder getWorldBorder() { return border; }
        @Override public boolean isClientSide() { return client; }
        @Override public boolean isPositionEntityTicking(BlockPos pos) { return ticking; }
        @Override public Iterable<VoxelShape> getBlockCollisions(Entity source, AABB area) {
            return List.of();
        }
        @Override public List<Entity> getEntities(Entity except, AABB area, Predicate<? super Entity> predicate) {
            return bodies.stream().filter(e -> e != except && area.intersects(e.getBoundingBox()))
                .filter(predicate).toList();
        }
    }

    // Only the inputs normally supplied by synced data, game mode or the current block.
    static final class Shell extends Shulker {
        Shell() { super(null, null); }

        // A newly tracked, floor-attached shell starts closed. Only the raw
        // peek byte is synced. Let the real tick method move the lid.
        void advance(byte raw, int ticks) throws Exception {
            var data = blank(SynchedEntityData.class);
            var items = new SynchedEntityData.DataItem<?>[DATA_PEEK_ID.id() + 1];
            items[DATA_PEEK_ID.id()] = new SynchedEntityData.DataItem<>(DATA_PEEK_ID, raw);
            var field = SynchedEntityData.class.getDeclaredField("itemsById");
            field.setAccessible(true);
            field.set(data, items);
            set(this, "entityData", data);
            var tick = Shulker.class.getDeclaredMethod("updatePeekAmount");
            tick.setAccessible(true);
            for (int i = 0; i < ticks; ++i) tick.invoke(this);
            setBoundingBox(makeBoundingBox(position()));
        }
        @Override public Direction getAttachFace() { return Direction.DOWN; }
        float health;
        @Override public float getHealth() { return health; }
        @Override public boolean onClimbable() { return false; }
    }

    static final class Ghast extends HappyGhast {
        Ghast() { super(null, null); }
        boolean baby, still;
        float health;
        @Override public float getHealth() { return health; }
        @Override public int getAge() { return baby ? -1 : 0; }
        @Override public boolean staysStill() { return still; }
        @Override public boolean onClimbable() { return false; }
    }

    static final class Animal extends Pig {
        Animal() { super(null, null); }
        boolean climbing;
        float health;
        @Override public float getHealth() { return health; }
        @Override public boolean onClimbable() { return climbing; }
    }

    static final class Player extends ServerPlayer {
        Player() { super(null, null, null, null); }
        GameType mode;
        float health;
        @Override public float getHealth() { return health; }
        @Override public GameType gameMode() { return mode; }
        @Override public boolean onClimbable() { return false; }
    }

    private static <T> T blank(Class<T> type) throws Exception {
        return type.cast(allocate.invoke(unsafe, type));
    }

    private static void set(Entity e, String name, Object value) throws Exception {
        Field field = Entity.class.getDeclaredField(name);
        field.setAccessible(true);
        field.set(e, value);
    }

    private static void ride(Entity rider, Entity vehicle) throws Exception {
        set(rider, "vehicle", vehicle);
        set(vehicle, "passengers", ImmutableList.<Entity>builder().addAll(vehicle.getPassengers()).add(rider).build());
    }

    private static Entity add(Arena world, String name, Vec3 pos) throws Exception {
        Entity body;
        EntityType<?> type;
        float health = name.startsWith("dead-") ? 0 : 10;
        switch (name) {
            case "none" -> { return null; }
            case "boat" -> { body = blank(Boat.class); type = EntityTypes.OAK_BOAT; }
            case "cart" -> { body = blank(Minecart.class); type = EntityTypes.MINECART; }
            case "shulker", "dead-shulker" -> {
                Shell shell = blank(Shell.class);
                shell.health = health;
                body = shell;
                type = EntityTypes.SHULKER;
            }
            case "ghast", "still-ghast", "baby-ghast", "dead-ghast", "ridden-ghast" -> {
                Ghast ghast = blank(Ghast.class);
                ghast.health = health;
                ghast.baby = name.equals("baby-ghast");
                ghast.still = ghast.baby || name.equals("still-ghast") || name.equals("dead-ghast");
                body = ghast;
                type = EntityTypes.HAPPY_GHAST;
            }
            case "player", "dead-player", "spectator", "player-top", "player-below" -> {
                Player player = blank(Player.class);
                player.mode = name.equals("spectator") ? GameType.SPECTATOR : GameType.SURVIVAL;
                player.health = health;
                body = player;
                type = EntityTypes.PLAYER;
            }
            case "pig", "dead-pig", "climbing-pig", "inactive-pig" -> {
                Animal pig = blank(Animal.class);
                pig.climbing = name.equals("climbing-pig");
                pig.health = health;
                body = pig;
                type = EntityTypes.PIG;
            }
            default -> throw new IllegalArgumentException(name);
        }
        set(body, "position", pos);
        set(body, "level", world);
        set(body, "passengers", ImmutableList.of());
        body.setId(world.bodies.size() + 1);
        body.setBoundingBox(type.getDimensions().makeBoundingBox(pos));
        world.bodies.add(body);
        if (name.equals("ridden-ghast")) ride(add(world, "pig", AWAY), body);
        return body;
    }

    private static boolean fits(Arena world, String line) throws Exception {
        String[] parts = line.split(" ");
        world.bodies = new ArrayList<>();
        world.client = !parts[0].equals("server");
        world.ticking = !parts[2].equals("inactive-pig");
        if (parts[0].equals("viewed")) {
            Shell shell = (Shell) add(world, "shulker", TARGET);
            shell.advance(Byte.parseByte(parts[2]), Integer.parseInt(parts[3]));
            return world.noCollision(null, new AABB(8.4, 65.7, 8.4, 8.6, 65.9, 8.6));
        }
        Entity target = add(world, parts[2], TARGET);
        Vec3 feet = switch (parts[1]) {
            case "player-top" -> new Vec3(3, 68, 5);
            case "player-below" -> new Vec3(3, 67.99, 5);
            default -> AWAY;
        };
        Entity source = parts[3].equals("self") ? target : add(world, parts[1], feet);
        switch (parts[3]) {
            case "apart", "self" -> {}
            case "riding" -> ride(source, target);
            case "passenger" -> ride(target, source);
            case "siblings" -> {
                Entity boat = add(world, "boat", AWAY);
                ride(source, boat);
                ride(target, boat);
            }
            case "nested" -> {
                Entity pig = add(world, "pig", AWAY);
                ride(source, pig);
                ride(pig, target);
            }
            default -> throw new IllegalArgumentException(parts[3]);
        }
        return world.noCollision(source, QUERY);
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var allocator = Class.forName("sun.misc.Unsafe");
        var field = allocator.getDeclaredField("theUnsafe");
        field.setAccessible(true);
        unsafe = field.get(null);
        allocate = allocator.getMethod("allocateInstance", Class.class);
        Arena world = blank(Arena.class);
        world.border = new WorldBorder();
        try (var out = Files.newBufferedWriter(Path.of(args[1]))) {
            for (String line : Files.readAllLines(Path.of(args[0]))) {
                out.write(line + " " + fits(world, line) + "\n");
            }
        }
    }
}
