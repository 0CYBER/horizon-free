package dev.horizonlab.parity;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.*;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.zip.ZipFile;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.ReloadableServerRegistries;
import net.minecraft.server.ReloadableServerResources;
import net.minecraft.server.ServerScoreboard;
import net.minecraft.server.dedicated.DedicatedServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.util.debug.ServerDebugSubscribers;
import net.minecraft.world.Difficulty;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.EntitySpawnRequest;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.projectile.Projectile;
import net.minecraft.world.flag.FeatureFlagSet;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.crafting.RecipeManager;
import net.minecraft.world.level.gamerules.GameRules;

/**
 * For every vanilla entity type, what its renderer is made of: the render layers its renderer adds, through
 * the renderer's whole superclass chain, and the {@code CustomHeadLayer.Transforms} its head layer uses. Read
 * from the class files of the pinned client jar with {@code javap -c}, so that no renderer is built: a
 * constructor's {@code new SomeLayer} that ends in {@code addLayer} is a layer of the renderer, and the
 * {@code CustomHeadLayer$Transforms} field a constructor reads before it calls the super constructor or the
 * head layer's constructor is the head transforms. One line per fact, sorted, for
 * tools/test_renderer_facts_parity.py: {@code <entity id>\tlayer\t<kind>} with a kind of
 * {@code custom_head}, {@code wings}, {@code armor}, {@code held}, {@code outer} or {@code other:<Layer>}, and
 * {@code <entity id>\tprojectile\t<item_billboard|other>} for a projectile,
 * {@code <entity id>\thead\t<yOffset> <skullYOffset> <horizontalScale> <verticalScale>} for a renderer with
 * a head layer, and {@code <entity id>\trenderer\t<the renderer's class>} for every type: {@code ?} for a
 * type no renderer of the client jar draws, {@code !} for one the exporter could not build.
 */
public final class VanillaRendererFactsExporter {
    static Object unsafe;
    static java.lang.reflect.Method allocate, putObject, objectFieldOffset;

    static Object alloc(Class<?> c) throws Exception { return allocate.invoke(unsafe, c); }

    static void put(Object target, Class<?> owner, String field, Object value) throws Exception {
        Field f = owner.getDeclaredField(field);
        long offset = (long) objectFieldOffset.invoke(unsafe, f);
        putObject.invoke(unsafe, target, offset, value);
    }

    /** A level that answers what an entity's constructor asks and nothing else, as {@code VanillaEntityTypeFactsExporter}'s does. */
    static final class Lvl extends ServerLevel {
        Lvl() { super(null, null, null, null, null, null, List.of(), false); }
        MinecraftServer fake;
        GameRules rules;
        int next = 1;
        @Override public MinecraftServer getServer() { return fake; }
        @Override public net.minecraft.core.RegistryAccess registryAccess() { return ParityData.access; }
        @Override public Difficulty getDifficulty() { return Difficulty.NORMAL; }
        @Override public long getGameTime() { return 0L; }
        @Override public int getNextEntityId() { return next++; }
        @Override public FeatureFlagSet enabledFeatures() { return FeatureFlags.REGISTRY.allFlags(); }
        @Override public GameRules getGameRules() { return rules; }
        @Override public int getSeaLevel() { return 63; }
        net.minecraft.world.attribute.EnvironmentAttributeSystem attributes;
        @Override public net.minecraft.world.attribute.EnvironmentAttributeSystem environmentAttributes() { return attributes; }
    }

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
        var resources = Class.forName("net.minecraft.server.MinecraftServer$ReloadableResources").getDeclaredConstructors()[0];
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

    /** One renderer class as `javap -c` shows it: its superclass, the entity it draws, the layers its constructors add and the head transforms fields they read. */
    record Cls(String name, String superName, String entity, List<String> layers, List<String> headFields, boolean concrete) {}

    /** A class header line of `javap`: its name, the class it extends (its type arguments dropped) and, when it has
     * them, those arguments as printed; `null` for a class with no superclass clause. */
    record Header(String name, String superName, String superArguments, String firstTypeParameterBound) {}

    /** The header of a class line (`public abstract class A<T extends X> extends B<T> implements C {`), or `null`. */
    static Header header(String line) {
        if (!line.matches("^(?:public |abstract |final )*class .*\\{\\s*$")) return null;
        String rest = line.substring(line.indexOf(" class ") + 7, line.length() - 1).trim();
        String name = rest.split("[< ]", 2)[0];
        String tail = rest.substring(name.length()).trim();
        String bound = null;
        if (tail.startsWith("<")) {
            // The class's own type parameters, nested `<>` included, end at the bracket that closes the first.
            int depth = 0;
            int end = -1;
            for (int i = 0; i < tail.length(); i++) {
                char c = tail.charAt(i);
                if (c == '<') depth++;
                if (c == '>' && --depth == 0) { end = i; break; }
            }
            // A concrete renderer may stay generic (`SpiderRenderer<T extends Spider>`): its entity is the bound.
            Matcher first = Pattern.compile("^\\s*\\w+\\s+extends\\s+([\\w.$]+)").matcher(tail.substring(1, end));
            if (first.find()) bound = first.group(1);
            tail = tail.substring(end + 1).trim();
        }
        if (!tail.startsWith("extends")) return new Header(name, null, null, bound);
        tail = tail.substring("extends".length()).trim();
        int implementsAt = tail.indexOf(" implements ");
        if (implementsAt >= 0) tail = tail.substring(0, implementsAt).trim();
        int typeArguments = tail.indexOf('<');
        if (typeArguments < 0) return new Header(name, tail, null, bound);
        return new Header(name, tail.substring(0, typeArguments).trim(), tail.substring(typeArguments + 1, tail.length() - 1), bound);
    }

    static final Pattern NEW = Pattern.compile("^\\s+\\d+: new\\s+#\\d+\\s+// class (\\S+)$");
    static final Pattern ADD = Pattern.compile("^\\s+\\d+: invokevirtual\\s+#\\d+\\s+// Method (?:[\\w/$]+\\.)?addLayer:");
    static final Pattern TRANSFORMS = Pattern.compile(
        "^\\s+\\d+: getstatic\\s+#\\d+\\s+// Field (?:([\\w/$]+)\\.)?([\\w$]+):L\\S*CustomHeadLayer\\$Transforms;$");

    /** The classes of one `javap -c` run, in the order it printed them. */
    static List<Cls> parse(List<String> lines) {
        List<Cls> classes = new ArrayList<>();
        Cls current = null;
        String simple = null;
        boolean inConstructor = false;
        String pendingLayer = null;
        for (String line : lines) {
            Header header = header(line);
            if (header != null && !line.startsWith(" ")) {
                String name = header.name();
                simple = name.substring(name.lastIndexOf('.') + 1);
                String entity = null;
                if (header.superArguments() != null) {
                    // The first type argument of the direct superclass is the entity the renderer draws
                    // (`extends MobRenderer<Villager, …>`); of an abstract renderer it is a type variable.
                    String first = header.superArguments().split(",", 2)[0].trim();
                    if (!first.contains(".") && header.firstTypeParameterBound() != null) first = header.firstTypeParameterBound();
                    if (first.contains(".") && !first.contains("<")) entity = first;
                }
                current = new Cls(name, header.superName(), entity, new ArrayList<>(), new ArrayList<>(), !line.contains("abstract class"));
                classes.add(current);
                inConstructor = false;
                pendingLayer = null;
                continue;
            }
            if (current == null) continue;
            if (line.startsWith("    ")) {
                Matcher instruction = NEW.matcher(line);
                if (instruction.matches()) {
                    // A layer added as an anonymous subclass (`new ItemInHandLayer<>(this) { … }` of the
                    // illagers) is created under its owner's name: the layer is its superclass.
                    String created = instruction.group(1);
                    if (!created.endsWith("Layer") && created.contains("$")) {
                        try {
                            for (Class<?> c = Class.forName(created.replace('/', '.'), false, VanillaRendererFactsExporter.class.getClassLoader());
                                 c != null; c = c.getSuperclass()) {
                                if (c.getSimpleName().endsWith("Layer")) {
                                    created = c.getName().replace('.', '/');
                                    break;
                                }
                            }
                        } catch (ClassNotFoundException | LinkageError notLoaded) {
                            // left as created: no layer is recorded for it
                        }
                    }
                    if (created.endsWith("Layer")) pendingLayer = created;
                }
                if (!inConstructor) continue;
                if (ADD.matcher(line).lookingAt() && pendingLayer != null && !current.layers().contains(pendingLayer)) {
                    current.layers().add(pendingLayer);
                }
                Matcher field = TRANSFORMS.matcher(line);
                if (field.lookingAt()) {
                    String owner = field.group(1) != null ? field.group(1) : current.name().replace('.', '/');
                    String ref = owner + "." + field.group(2);
                    if (!current.headFields().contains(ref)) current.headFields().add(ref);
                }
                continue;
            }
            // A member's line: a constructor's starts the body a layer is added in.
            inConstructor = line.matches("^  (?:public |protected |private )?[\\w.$]*\\." + Pattern.quote(simple) + "\\(.*\\);\\s*$");
            pendingLayer = null;
        }
        return classes;
    }

    /** The kind of a layer, as Horizon's tables answer for it. */
    static String kind(String layer) {
        String simple = simple(layer);
        if (simple.equals("CustomHeadLayer")) return "custom_head";
        if (simple.equals("WingsLayer")) return "wings";
        if (simple.equals("HumanoidArmorLayer")) return "armor";
        // The layers that draw a second shell of the body over its own: the drowned's, the frostbite's and the
        // slime's outer layers, and the stray's and the bogged's overlay. Horizon names the models of these layers `#outer`.
        if (simple.endsWith("OuterLayer") || simple.equals("SkeletonClothingLayer")) return "outer";
        // `ItemInHandLayer` and its subclasses (`PlayerItemInHandLayer` of the player's renderers), and
        // the layers a renderer adds to draw a held item of its own, which vanilla names `*ItemLayer`
        // (`FoxHeldItemLayer`, `PandaHoldsItemLayer`, `DolphinCarryingItemLayer`, `WitchItemLayer`,
        // `CrossedArmsItemLayer`).
        if (extendsLayer(layer, "ItemInHandLayer") || simple.endsWith("ItemLayer")) return "held";
        return "other:" + simple;
    }

    /** The last name of the class `name`, as `javap` prints it (`net/minecraft/…/ItemInHandLayer`). */
    static String simple(String name) {
        return name.substring(name.lastIndexOf('/') + 1);
    }

    /** Whether the layer is the class `base` or a subclass of it, read from the classes without
     * initializing them; `false` for a class that does not load. */
    static boolean extendsLayer(String layer, String base) {
        for (String name = layer; name != null && !name.equals("java/lang/Object"); ) {
            if (simple(name).equals(base)) return true;
            try {
                Class<?> superclass = Class.forName(name.replace('/', '.'), false, VanillaRendererFactsExporter.class.getClassLoader()).getSuperclass();
                name = superclass == null ? null : superclass.getName().replace('.', '/');
            } catch (ClassNotFoundException | LinkageError notLoaded) {
                return false;
            }
        }
        return false;
    }

    /** The components of the `Transforms` a static field holds, in the record's order; `?` when it cannot be read. */
    static String transforms(String ref, StringBuilder notes) {
        int dot = ref.lastIndexOf('.');
        try {
            Class<?> owner = Class.forName(ref.substring(0, dot).replace('/', '.'));
            Field field = owner.getDeclaredField(ref.substring(dot + 1));
            field.setAccessible(true);
            Object value = field.get(null);
            List<String> components = new ArrayList<>();
            for (String component : new String[] {"yOffset", "skullYOffset", "horizontalScale", "verticalScale"}) {
                components.add(value.getClass().getMethod(component).invoke(value).toString());
            }
            return String.join(" ", components);
        } catch (Throwable t) {
            notes.append(ref).append(": ").append(t).append('\n');
            return "?";
        }
    }

    public static void main(String[] args) throws Exception {
        Path client = Path.of(args[1]);
        List<String> names = new ArrayList<>();
        try (var jar = new ZipFile(client.toFile())) {
            for (var entries = jar.entries(); entries.hasMoreElements(); ) {
                String entry = entries.nextElement().getName();
                if (entry.startsWith("net/minecraft/client/renderer/entity/") && entry.endsWith("Renderer.class") && !entry.contains("$")) {
                    names.add(entry.substring(0, entry.length() - 6).replace('/', '.'));
                }
            }
        }
        List<String> command = new ArrayList<>(List.of(
            Path.of(System.getProperty("java.home"), "bin", "javap").toString(), "-p", "-c", "-cp", client.toString()));
        command.addAll(names);
        List<String> lines = new ArrayList<>();
        Process javap = new ProcessBuilder(command).redirectErrorStream(true).start();
        try (var output = new BufferedReader(new InputStreamReader(javap.getInputStream(), StandardCharsets.UTF_8))) {
            String line;
            while ((line = output.readLine()) != null) lines.add(line);
        }
        if (javap.waitFor() != 0) throw new IllegalStateException("javap exited " + javap.exitValue());
        Map<String, Cls> byName = new HashMap<>();
        for (Cls cls : parse(lines)) byName.put(cls.name(), cls);
        if (System.getenv("RENDERER_FACTS_DEBUG") != null) {
            Files.write(Path.of(args[0] + ".javap.txt"), lines, StandardCharsets.UTF_8);
            System.err.println("javap: " + names.size() + " classes asked, " + lines.size() + " lines, " + byName.size() + " parsed");
            for (String probe : new String[] {"FrostbiteRenderer", "HumanoidMobRenderer", "AbstractZombieRenderer", "ZombieRenderer", "EvokerRenderer", "SpiderRenderer"}) {
                Cls c = byName.get("net.minecraft.client.renderer.entity." + probe);
                System.err.println(probe + ": " + c);
            }
        }

        ParityData.init();
        ServerLevel level = level();
        StringBuilder notes = new StringBuilder();
        TreeSet<String> out = new TreeSet<>();
        for (EntityType<?> type : BuiltInRegistries.ENTITY_TYPE) {
            String id = BuiltInRegistries.ENTITY_TYPE.getKey(type).toString();
            Class<?> entityClass;
            Entity entity;
            try {
                // The checks `create` would make want a world; the class does not.
                entity = type.create(level, new EntitySpawnRequest(EntitySpawnReason.LOAD, true));
                entityClass = entity.getClass();
            } catch (Throwable t) {
                notes.append(id).append(": ").append(t).append('\n');
                out.add(id + "\trenderer\t!");
                continue;
            }
            // The renderer whose entity is the most specific one this entity's class belongs to.
            Cls best = null;
            Class<?> bestEntity = null;
            for (Cls cls : byName.values().stream().sorted(Comparator.comparing(Cls::name)).toList()) {
                if (!cls.concrete() || cls.entity() == null) continue;
                Class<?> renders;
                try {
                    renders = Class.forName(cls.entity(), false, VanillaRendererFactsExporter.class.getClassLoader());
                } catch (ClassNotFoundException | LinkageError unloaded) {
                    notes.append(cls.name()).append(": ").append(unloaded).append('\n');
                    continue;
                }
                if (renders.isAssignableFrom(entityClass) && (bestEntity == null || bestEntity.isAssignableFrom(renders))) {
                    best = cls;
                    bestEntity = renders;
                }
            }
            if (best == null) {
                out.add(id + "\trenderer\t?");
                continue;
            }
            out.add(id + "\trenderer\t" + best.name());
            // A projectile drawn as `ThrownItemRenderer`'s item billboard; any other renderer of it is `other`.
            if (entity instanceof Projectile) {
                boolean billboard = best.name().equals("net.minecraft.client.renderer.entity.ThrownItemRenderer");
                out.add(id + "\tprojectile\t" + (billboard ? "item_billboard" : "other"));
            }
            List<String> layerClasses = new ArrayList<>();
            List<String> headFields = new ArrayList<>();
            Set<String> seen = new HashSet<>();
            for (Cls c = best; c != null && seen.add(c.name()); c = byName.get(c.superName())) {
                layerClasses.addAll(c.layers());
                headFields.addAll(c.headFields());
            }
            for (String layer : layerClasses) out.add(id + "\tlayer\t" + kind(layer));
            if (layerClasses.stream().anyMatch(layer -> layer.endsWith("/CustomHeadLayer"))) {
                // The transforms of the most derived class that names one; `HumanoidMobRenderer` itself reads
                // `Transforms.DEFAULT` for a renderer that passes none.
                String values = "0.0 0.0 1.0 1.0";
                if (!headFields.isEmpty()) values = transforms(headFields.getFirst(), notes);
                out.add(id + "\thead\t" + values);
            }
        }
        Files.write(Path.of(args[0]), out, StandardCharsets.UTF_8);
        System.err.print(notes);
    }
}
