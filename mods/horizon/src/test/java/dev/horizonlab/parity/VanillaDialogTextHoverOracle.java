package dev.horizonlab.parity;

import com.google.gson.*;
import com.mojang.blaze3d.font.GlyphInfo;
import com.mojang.blaze3d.font.GlyphProvider;
import com.mojang.blaze3d.font.UnbakedGlyph;
import com.mojang.serialization.JsonOps;
import java.io.InputStreamReader;
import java.lang.reflect.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.ActiveTextCollector;
import net.minecraft.client.gui.Font;
import net.minecraft.client.gui.GlyphSource;
import net.minecraft.client.gui.GuiGraphicsExtractor;
import net.minecraft.client.gui.TextAlignment;
import net.minecraft.client.gui.font.glyphs.BakedGlyph;
import net.minecraft.client.gui.font.glyphs.BakedSheetGlyph;
import net.minecraft.client.gui.font.providers.GlyphProviderDefinition;
import net.minecraft.client.renderer.state.gui.GuiRenderState;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.chat.*;
import net.minecraft.resources.Identifier;
import net.minecraft.server.packs.PackLocationInfo;
import net.minecraft.server.packs.PackResources;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.PathPackResources;
import net.minecraft.server.packs.repository.PackSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.server.packs.resources.ResourceManager;
import net.minecraft.util.RandomSource;
import org.joml.Matrix3x2fStack;

/**
 * Vanilla 26.3 oracle for dialog text hover, hand-cursor and click hit-testing:
 * loads a pack's bitmap/space fonts through vanilla's own GlyphProviderDefinition
 * codec, bakes glyphs through BakedSheetGlyph without a GPU, and runs the real
 * GuiGraphicsExtractor.RenderingTextCollector and ActiveTextCollector.ClickableStyleFinder
 * across every case's lines.
 *
 * usage: VanillaDialogTextHoverOracle PACK_DIR INPUTS OUTPUT
 */
public final class VanillaDialogTextHoverOracle {
    static Object unsafe;
    static Method allocate;

    @SuppressWarnings("unchecked")
    static <T> T alloc(Class<T> type) throws Exception {
        return (T) allocate.invoke(unsafe, type);
    }

    static void set(Object target, Class<?> owner, String name, Object value) throws Exception {
        Field field = owner.getDeclaredField(name);
        field.setAccessible(true);
        field.set(target, value);
    }

    static Object get(Object target, Class<?> owner, String name) throws Exception {
        Field field = owner.getDeclaredField(name);
        field.setAccessible(true);
        return field.get(target);
    }

    /** FontTexture.add without a GPU texture: preserves BakedSheetGlyph bounds exactly. */
    static final UnbakedGlyph.Stitcher STITCHER = new UnbakedGlyph.Stitcher() {
        @Override
        public BakedGlyph stitch(GlyphInfo info, com.mojang.blaze3d.font.GlyphBitmap bitmap) {
            return new BakedSheetGlyph(info, null, null, 0, 0, 0, 0,
                bitmap.getLeft(), bitmap.getRight(), bitmap.getTop(), bitmap.getBottom());
        }

        @Override
        public BakedGlyph getMissing() {
            return MISSING;
        }
    };

    static final BakedGlyph MISSING = new BakedSheetGlyph(
        GlyphInfo.simple(6.0F), null, null, 0, 0, 0, 0, 0, 5, 0, 8);

    static GlyphSource loadFontSet(ResourceManager resources, Identifier fontId) throws Exception {
        List<GlyphProvider> providers = new ArrayList<>();
        loadProviders(resources, fontId, providers, new HashSet<>());
        Map<Integer, BakedGlyph> baked = new HashMap<>();
        return new GlyphSource() {
            @Override
            public BakedGlyph getGlyph(int codepoint) {
                return baked.computeIfAbsent(codepoint, c -> {
                    for (GlyphProvider provider : providers) {
                        UnbakedGlyph glyph = provider.getGlyph(c);
                        if (glyph != null) return glyph.bake(STITCHER);
                    }
                    return MISSING;
                });
            }

            @Override
            public BakedGlyph getRandomGlyph(RandomSource random, int width) {
                return getGlyph('?');
            }
        };
    }

    static void loadProviders(ResourceManager resources, Identifier fontId, List<GlyphProvider> providers,
                              Set<Identifier> visiting) throws Exception {
        if (!visiting.add(fontId)) return;
        Identifier file = fontId.withPath("font/" + fontId.getPath() + ".json");
        var opt = resources.getResource(file);
        if (opt.isEmpty()) return;
        try (var reader = new InputStreamReader(opt.get().open(), StandardCharsets.UTF_8)) {
            JsonObject json = JsonParser.parseReader(reader).getAsJsonObject();
            for (JsonElement element : json.getAsJsonArray("providers")) {
                var conditional = GlyphProviderDefinition.Conditional.CODEC.parse(JsonOps.INSTANCE, element).getOrThrow();
                if (!conditional.filter().apply(Set.of())) continue;
                var unpacked = conditional.definition().unpack();
                if (unpacked.left().isPresent()) {
                    providers.add(unpacked.left().orElseThrow().load(resources));
                } else {
                    loadProviders(resources, unpacked.right().orElseThrow().id(), providers, visiting);
                }
            }
        } finally {
            visiting.remove(fontId);
        }
    }

    static Font buildFont(Path packDir) throws Exception {
        ResourceManager vanilla = ParityFont.resources();
        PackLocationInfo info = new PackLocationInfo("custom-test", Component.literal("custom-test"), PackSource.DEFAULT, Optional.empty());
        PackResources customPack = new PathPackResources(info, packDir);
        List<PackResources> packs = new ArrayList<>();
        vanilla.listPacks().forEach(packs::add);
        packs.add(customPack);
        ResourceManager resources = new MultiPackResourceManager(PackType.CLIENT_RESOURCES, packs);

        // ClientLanguage gives real FormattedBidiReorder in Component.getVisualOrderText().
        net.minecraft.locale.Language.inject(
            net.minecraft.client.resources.language.ClientLanguage.loadFrom(resources, List.of("en_us"), false));

        Map<Identifier, GlyphSource> sets = new HashMap<>();
        sets.put(Identifier.withDefaultNamespace("default"), loadFontSet(resources, Identifier.withDefaultNamespace("default")));
        sets.put(Identifier.parse("custom:strip"), loadFontSet(resources, Identifier.parse("custom:strip")));
        GlyphSource missingSource = new GlyphSource() {
            @Override public BakedGlyph getGlyph(int codepoint) { return MISSING; }
            @Override public BakedGlyph getRandomGlyph(RandomSource random, int width) { return MISSING; }
        };
        var white = new BakedSheetGlyph(GlyphInfo.simple(6.0F), null, null, 0, 0, 0, 0, 0, 5, 0, 8);
        return new Font(new Font.Provider() {
            @Override
            public GlyphSource glyphs(FontDescription description) {
                if (description instanceof FontDescription.Resource res) {
                    return sets.getOrDefault(res.id(), missingSource);
                }
                return sets.getOrDefault(Identifier.withDefaultNamespace("default"), missingSource);
            }

            @Override
            public net.minecraft.client.gui.font.glyphs.EffectGlyph effect() {
                return white;
            }
        });
    }

    static String hoverTag(Style style) {
        if (style == null || style.getHoverEvent() == null) return null;
        HoverEvent hover = style.getHoverEvent();
        if (hover instanceof HoverEvent.ShowText showText) {
            return "text:" + showText.value().getString();
        }
        if (hover instanceof HoverEvent.ShowItem showItem) {
            Identifier id = BuiltInRegistries.ITEM.getKey(showItem.item().item().value());
            return "item:" + id;
        }
        if (hover instanceof HoverEvent.ShowEntity showEntity) {
            Identifier id = BuiltInRegistries.ENTITY_TYPE.getKey(showEntity.entity().type);
            return "entity:" + id;
        }
        return "other:" + hover.action().getSerializedName();
    }

    static String clickTag(Style style) {
        if (style == null || style.getClickEvent() == null) return null;
        ClickEvent click = style.getClickEvent();
        if (click instanceof ClickEvent.Custom custom) {
            return custom.id().toString();
        }
        return click.action().getSerializedName();
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        var unsafeField = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        unsafeField.setAccessible(true);
        unsafe = unsafeField.get(null);
        allocate = unsafe.getClass().getMethod("allocateInstance", Class.class);

        Path packDir = Path.of(args[0]);
        Path inputPath = Path.of(args[1]);
        Path outputPath = Path.of(args[2]);

        Font font = buildFont(packDir);
        Minecraft minecraft = alloc(Minecraft.class);
        set(minecraft, Minecraft.class, "font", font);
        Class<?> scissorClass = Class.forName("net.minecraft.client.gui.GuiGraphicsExtractor$ScissorStack");
        Constructor<?> scissorCtor = scissorClass.getDeclaredConstructor(net.minecraft.client.gui.navigation.ScreenRectangle.class);
        scissorCtor.setAccessible(true);
        var screenRect = new net.minecraft.client.gui.navigation.ScreenRectangle(0, 0, 1000, 1000);

        var jsonOps = ParityData.access.createSerializationContext(JsonOps.INSTANCE);
        List<String> out = new ArrayList<>();
        for (String raw : Files.readAllLines(inputPath, StandardCharsets.UTF_8)) {
            if (raw.isBlank()) continue;
            JsonObject test = JsonParser.parseString(raw).getAsJsonObject();
            String name = test.get("name").getAsString();
            JsonArray cursor = test.getAsJsonArray("cursor");
            int mx = cursor.get(0).getAsInt();
            int my = cursor.get(1).getAsInt();

            GuiGraphicsExtractor graphics = alloc(GuiGraphicsExtractor.class);
            set(graphics, GuiGraphicsExtractor.class, "minecraft", minecraft);
            set(graphics, GuiGraphicsExtractor.class, "pose", new Matrix3x2fStack(16));
            set(graphics, GuiGraphicsExtractor.class, "scissorStack", scissorCtor.newInstance(screenRect));
            set(graphics, GuiGraphicsExtractor.class, "guiRenderState", new GuiRenderState());
            set(graphics, GuiGraphicsExtractor.class, "mouseX", mx);
            set(graphics, GuiGraphicsExtractor.class, "mouseY", my);

            ActiveTextCollector collector = graphics.textRenderer(GuiGraphicsExtractor.HoveredTextEffects.TOOLTIP_AND_CURSOR);
            ActiveTextCollector.ClickableStyleFinder finder = new ActiveTextCollector.ClickableStyleFinder(font, mx, my);

            for (JsonElement lineEl : test.getAsJsonArray("lines")) {
                JsonObject lineObj = lineEl.getAsJsonObject();
                int x = lineObj.get("x").getAsInt();
                int y = lineObj.get("y").getAsInt();
                Component comp = ComponentSerialization.CODEC.parse(jsonOps, lineObj.get("component")).getOrThrow();
                var seq = comp.getVisualOrderText();
                collector.accept(TextAlignment.LEFT, x, y, seq);
                finder.accept(TextAlignment.LEFT, x, y, seq);
            }

            Style hoveredStyle = (Style) get(graphics, GuiGraphicsExtractor.class, "hoveredTextStyle");
            Style clickableStyle = (Style) get(graphics, GuiGraphicsExtractor.class, "clickableTextStyle");
            Style clickedStyle = finder.result();

            JsonObject row = new JsonObject();
            String click = clickTag(clickedStyle);
            if (click == null) row.add("click", JsonNull.INSTANCE); else row.addProperty("click", click);
            row.addProperty("clickable", clickableStyle != null && clickableStyle.getClickEvent() != null);
            String hover = hoverTag(hoveredStyle);
            if (hover == null) row.add("hover", JsonNull.INSTANCE); else row.addProperty("hover", hover);
            row.addProperty("name", name);
            out.add(row.toString());
        }
        Files.write(outputPath, out, StandardCharsets.UTF_8);
    }
}
