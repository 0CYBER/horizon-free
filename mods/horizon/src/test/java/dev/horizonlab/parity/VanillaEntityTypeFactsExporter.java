package dev.horizonlab.parity;

import com.mojang.serialization.JsonOps;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.*;
import java.util.zip.ZipFile;
import net.minecraft.core.Holder;
import net.minecraft.core.Registry;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.resources.Identifier;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.ReloadableServerRegistries;
import net.minecraft.server.ReloadableServerResources;
import net.minecraft.server.ServerScoreboard;
import net.minecraft.server.dedicated.DedicatedServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.tags.TagFile;
import net.minecraft.tags.TagLoader;
import net.minecraft.util.debug.ServerDebugSubscribers;
import net.minecraft.world.Difficulty;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.EntitySpawnRequest;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.Mob;
import net.minecraft.world.entity.ai.goal.Goal;
import net.minecraft.world.entity.ai.goal.GoalSelector;
import net.minecraft.world.entity.ai.goal.MeleeAttackGoal;
import net.minecraft.world.entity.ai.goal.RangedAttackGoal;
import net.minecraft.world.entity.ai.goal.ZombieAttackGoal;
import net.minecraft.world.entity.monster.zombie.Zombie;
import net.minecraft.world.flag.FeatureFlagSet;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.crafting.RecipeManager;
import net.minecraft.world.level.gamerules.GameRules;
import net.minecraft.world.phys.Vec3;

/**
 * For every vanilla entity type, the facts Horizon keeps tables of: the entity type tags it is in
 * (the vanilla data pack's, as a server load resolves them), the classes it extends up to
 * {@code Entity}, its door goals once its spawn rolled {@code canBreakDoors}, the conversions a
 * {@code Zombie} can run, the two points {@code positionRider} seats a rider with (with a pig
 * as the other party), a {@code Zombie}'s attack interval ({@code ZombieAttackGoal}, a
 * {@code MeleeAttackGoal}) and whether its ranged goal stops once it is in range
 * ({@code RangedAttackGoal.stopWhenInRange()}). One line per fact, sorted, for tools/test_entity_type_facts_parity.py:
 * {@code <entity id>\t<tag|class|goal|converts|seat|melee|ranged>\t<the fact>}. A type the stand-in level cannot
 * create prints {@code <entity id>\tclass\t?}.
 */
public final class VanillaEntityTypeFactsExporter {
    static Object unsafe;
    static Method allocate, putObject, objectFieldOffset;

    static Object alloc(Class<?> c) throws Exception { return allocate.invoke(unsafe, c); }

    static void put(Object target, Class<?> owner, String field, Object value) throws Exception {
        Field f = owner.getDeclaredField(field);
        long offset = (long) objectFieldOffset.invoke(unsafe, f);
        putObject.invoke(unsafe, target, offset, value);
    }

    /** One registry's vanilla tags, as {@code VanillaMobDataExporter.bindTags} builds them before it binds them. */
    private static <T> Map<Identifier, List<Holder<T>>> tags(ZipFile jar, Registry<T> registry, String folder) throws Exception {
        var loader = new TagLoader<Holder<T>>((id, required) -> registry.get(id).map(value -> (Holder<T>) value), "tags/" + folder);
        var definitions = new HashMap<Identifier, List<TagLoader.EntryWithSource>>();
        var prefix = "data/minecraft/tags/" + folder + "/";
        var entries = jar.entries();
        while (entries.hasMoreElements()) {
            var entry = entries.nextElement();
            var name = entry.getName();
            if (!name.startsWith(prefix) || !name.endsWith(".json")) continue;
            var text = new String(jar.getInputStream(entry).readAllBytes(), StandardCharsets.UTF_8);
            var file = TagFile.CODEC.parse(JsonOps.INSTANCE, com.google.gson.JsonParser.parseString(text)).getOrThrow();
            var list = new ArrayList<TagLoader.EntryWithSource>();
            for (var e : file.entries()) list.add(new TagLoader.EntryWithSource(e, "vanilla"));
            definitions.put(Identifier.parse("minecraft:" + name.substring(prefix.length(), name.length() - 5)), list);
        }
        return loader.build(definitions);
    }

    /** A level that answers what an entity's constructor asks and nothing else, as {@code VanillaEntityDeathLootOracle}'s does. */
    static final class Lvl extends ServerLevel {
        Lvl() { super(null, null, null, null, null, null, List.of(), false); }
        MinecraftServer fake;
        GameRules rules;
        int next = 1;
        @Override public MinecraftServer getServer() { return fake; }
        @Override public RegistryAccess registryAccess() { return ParityData.access; }
        @Override public Difficulty getDifficulty() { return Difficulty.NORMAL; }
        @Override public long getGameTime() { return 0L; }
        @Override public int getNextEntityId() { return next++; }
        @Override public FeatureFlagSet enabledFeatures() { return FeatureFlags.REGISTRY.allFlags(); }
        @Override public GameRules getGameRules() { return rules; }
        @Override public int getSeaLevel() { return 63; }
        net.minecraft.world.attribute.EnvironmentAttributeSystem attributes;
        @Override public net.minecraft.world.attribute.EnvironmentAttributeSystem environmentAttributes() { return attributes; }
    }

    /** The level over the data pack {@code ParityData.init} loaded, with a server that answers what a mob's navigation asks. */
    static ServerLevel level() throws Exception {
        var unsafeField = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        unsafeField.setAccessible(true);
        unsafe = unsafeField.get(null);
        allocate = unsafe.getClass().getMethod("allocateInstance", Class.class);
        putObject = unsafe.getClass().getMethod("putObject", Object.class, long.class, Object.class);
        objectFieldOffset = unsafe.getClass().getMethod("objectFieldOffset", Field.class);

        MinecraftServer server = (MinecraftServer) alloc(DedicatedServer.class);
        put(server, MinecraftServer.class, "debugSubscribers", alloc(ServerDebugSubscribers.class));
        ReloadableServerResources managers = (ReloadableServerResources) alloc(ReloadableServerResources.class);
        put(managers, ReloadableServerResources.class, "fullRegistryHolder", new ReloadableServerRegistries.Holder(ParityData.lookup));
        Constructor<?> resources = Class.forName("net.minecraft.server.MinecraftServer$ReloadableResources").getDeclaredConstructors()[0];
        resources.setAccessible(true);
        put(server, MinecraftServer.class, "resources", resources.newInstance(null, managers));
        var recipes = new RecipeManager(ParityData.lookup);
        recipes.finalizeRecipeLoading(FeatureFlags.REGISTRY.allFlags());
        put(managers, ReloadableServerResources.class, "recipes", recipes);
        put(server, MinecraftServer.class, "scoreboard", new ServerScoreboard(server));

        Lvl level = (Lvl) alloc(Lvl.class);
        level.fake = server;
        level.rules = new GameRules(FeatureFlags.REGISTRY.allFlags());
        level.attributes = net.minecraft.world.attribute.EnvironmentAttributeSystem.builder().build();
        put(level, ServerLevel.class, "server", server);
        return level;
    }

    /**
     * The door goals of the mob once its spawn rolled door breaking (`Zombie.setCanBreakDoors` adds its goal;
     * `GoalSelector` is protected). Horizon registers the goal of every kind that can roll it and lets the roll
     * decide at run time, so the goal is read here with the roll at yes.
     */
    private static void goals(Mob mob, String id, Set<String> lines) throws Exception {
        if (mob instanceof Zombie zombie) zombie.setCanBreakDoors(true);
        for (var wrapped : selector(mob).getAvailableGoals()) {
            String goal = wrapped.getGoal().getClass().getSimpleName();
            if (goal.contains("BreakDoor")) lines.add(id + "\tgoal\t" + goal);
        }
    }

    /** The mob's goal selector, which {@code Mob} keeps protected. */
    private static GoalSelector selector(Mob mob) throws Exception {
        Field field = Mob.class.getDeclaredField("goalSelector");
        field.setAccessible(true);
        return (GoalSelector) field.get(mob);
    }

    /** {@code ZombieAttackGoal}'s attack interval ({@code MeleeAttackGoal.attackInterval}, the ticks {@code ticksUntilNextAttack}
     * starts at) and {@code RangedAttackGoal}'s {@code stopWhenInRange()}, read from the zombie's goals. */
    private static void attacks(Zombie zombie, String id, Set<String> lines) throws Exception {
        Field interval = MeleeAttackGoal.class.getDeclaredField("attackInterval");
        interval.setAccessible(true);
        Method stops = RangedAttackGoal.class.getDeclaredMethod("stopWhenInRange");
        stops.setAccessible(true);
        for (var wrapped : selector(zombie).getAvailableGoals()) {
            Goal goal = wrapped.getGoal();
            if (goal instanceof ZombieAttackGoal) lines.add(id + "\tmelee\t" + interval.getInt(goal));
            if (goal instanceof RangedAttackGoal) lines.add(id + "\tranged\t" + ((boolean) stops.invoke(goal) ? "stops" : "closes"));
        }
    }

    /** The kinds `Zombie`'s two trackers can turn the mob into (`Zombie.tick` ticks a tracker only while its gate lets it); a tracker shakes the mob while it runs. */
    private static void conversions(Entity entity, String id, Set<String> lines) throws Exception {
        if (!(entity instanceof Zombie)) return;
        for (var conversion : Map.of("Drowning", "water", "Freezing", "snow").entrySet()) {
            Method gate = Zombie.class.getDeclaredMethod(conversion.getKey().equals("Drowning") ? "convertsInWater" : "convertsWhenFreezing");
            Method target = Zombie.class.getDeclaredMethod("convertsToWhen" + conversion.getKey());
            gate.setAccessible(true);
            target.setAccessible(true);
            EntityType<?> to = (EntityType<?>) target.invoke(entity);
            if ((boolean) gate.invoke(entity) && to != null) {
                lines.add(id + "\tconverts\t" + conversion.getValue() + "\t" + BuiltInRegistries.ENTITY_TYPE.getKey(to));
            }
        }
    }

    /** `positionRider`'s two points, grown and baby: where the passenger's attachment sits on the entity, and how far the entity's own seat is up in its vehicle. */
    private static void seats(Entity entity, Entity pig, String id, Set<String> lines) {
        try {
            // Horizon's points come before rotation.
            entity.setYRot(0.0F);
            pig.setYRot(0.0F);
            lines.add(id + "\tseat\tvehicle\t" + text(entity.getPassengerRidingPosition(pig).subtract(entity.position())));
            lines.add(id + "\tseat\trider\t" + text(entity.getVehicleAttachmentPoint(pig)));
            if (entity instanceof Mob mob) {
                // `Zombie` and the piglins keep their own baby flag; a mob that cannot be a baby stays grown.
                mob.setBaby(true);
                if (mob.isBaby()) {
                    entity.refreshDimensions();
                    lines.add(id + "\tseat\tvehicle_baby\t" + text(entity.getPassengerRidingPosition(pig).subtract(entity.position())));
                    lines.add(id + "\tseat\trider_baby\t" + text(entity.getVehicleAttachmentPoint(pig)));
                }
            }
        } catch (RuntimeException noSeats) {
            lines.add(id + "\tseat\t?\t" + noSeats);
        }
    }

    private static String text(Vec3 point) {
        return point.x + " " + point.y + " " + point.z;
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        ServerLevel level = level();
        TreeSet<String> lines = new TreeSet<>();
        Map<String, Entity> made = new HashMap<>();
        try (var jar = new ZipFile(args[1])) {
            var tags = tags(jar, BuiltInRegistries.ENTITY_TYPE, "entity_type");
            for (var tag : tags.entrySet()) {
                for (var member : tag.getValue()) {
                    lines.add(member.unwrapKey().orElseThrow().identifier() + "\ttag\t" + tag.getKey());
                }
            }
        }
        for (var type : BuiltInRegistries.ENTITY_TYPE) {
            String id = BuiltInRegistries.ENTITY_TYPE.getKey(type).toString();
            Entity entity = null;
            try {
                // The checks `create` would make want a world; the class does not.
                entity = type.create(level, new EntitySpawnRequest(EntitySpawnReason.LOAD, true));
            } catch (Throwable t) {
                System.err.println(id + ": " + t);
            }
            if (entity == null) {
                lines.add(id + "\tclass\t?");
                continue;
            }
            made.put(id, entity);
            for (Class<?> c = entity.getClass(); c != null && c != Entity.class; c = c.getSuperclass()) {
                lines.add(id + "\tclass\t" + c.getSimpleName());
            }
            if (entity instanceof Mob mob) {
                goals(mob, id, lines);
                conversions(entity, id, lines);
            }
            if (entity instanceof Zombie zombie) attacks(zombie, id, lines);
        }
        Entity pig = made.get("minecraft:pig");
        if (pig != null) {
            for (var entry : made.entrySet()) seats(entry.getValue(), pig, entry.getKey(), lines);
        }
        Files.write(Path.of(args[0]), lines, StandardCharsets.UTF_8);
    }
}
