package dev.horizonlab.parity;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.mojang.blaze3d.platform.NativeImage;
import com.mojang.blaze3d.vertex.VertexConsumer;
import java.io.PrintWriter;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import net.minecraft.client.renderer.state.gui.BlitRenderState;
import net.minecraft.client.renderer.texture.MissingTextureAtlasSprite;
import net.minecraft.client.renderer.texture.SpriteContents;
import net.minecraft.client.renderer.texture.SpriteLoader;
import net.minecraft.client.renderer.texture.Stitcher;
import net.minecraft.client.renderer.texture.StitcherException;
import net.minecraft.client.renderer.texture.TextureAtlasSprite;
import net.minecraft.client.resources.metadata.animation.FrameSize;
import net.minecraft.resources.Identifier;
import org.joml.Matrix3x2f;

/**
 * The GUI atlas for tools/test_gui_atlas_parity.py: the real Stitcher over real SpriteContents,
 * SpriteLoader.getStitchedSprites's TextureAtlasSprites, and the vertices BlitRenderState.buildVertices
 * makes of the UVs GuiGraphicsExtractor.blitSprite asks a sprite for. Floats are printed as raw bits.
 */
public final class VanillaGuiAtlasOracle {
    @SuppressWarnings("unchecked")
    public static void main(String[] args) throws Exception {
        Identifier gui = Identifier.parse("minecraft:gui");
        var gather = SpriteLoader.class.getDeclaredMethod("getStitchedSprites", Stitcher.class, int.class, int.class);
        gather.setAccessible(true);
        List<String> lines = Files.readAllLines(Path.of(args[0]), StandardCharsets.UTF_8);
        try (PrintWriter out = new PrintWriter(Files.newBufferedWriter(Path.of(args[1]), StandardCharsets.UTF_8))) {
            for (int n = 0; n < lines.size(); n++) {
                JsonObject input = JsonParser.parseString(lines.get(n)).getAsJsonObject();
                int max = input.get("max").getAsInt();
                out.println("== " + n);
                List<SpriteContents> sprites = new ArrayList<>();
                try {
                    Stitcher<SpriteContents> stitcher = new Stitcher<>(max, max, 0, 0);
                    for (var element : input.getAsJsonArray("sprites")) {
                        JsonArray s = element.getAsJsonArray();
                        int width = s.get(1).getAsInt();
                        int height = s.get(2).getAsInt();
                        SpriteContents contents = new SpriteContents(Identifier.parse(s.get(0).getAsString()),
                                new FrameSize(width, height), new NativeImage(width, height, true));
                        sprites.add(contents);
                        stitcher.registerSprite(contents);
                    }
                    try {
                        stitcher.stitch();
                    } catch (StitcherException e) {
                        out.println("too large");
                        continue;
                    }
                    int width = stitcher.getWidth();
                    int height = stitcher.getHeight();
                    out.println("atlas " + width + " " + height);
                    var regions = (Map<Identifier, TextureAtlasSprite>) gather.invoke(new SpriteLoader(gui, max), stitcher, width, height);
                    for (SpriteContents contents : sprites) {
                        TextureAtlasSprite s = regions.get(contents.name());
                        out.println(contents.name() + (s == null ? " left out" : bits(s.getU0(), s.getV0(), s.getU1(), s.getV1())));
                    }
                    // TextureAtlas.getSprite's fallback.
                    TextureAtlasSprite missing = regions.get(MissingTextureAtlasSprite.getLocation());
                    for (var element : input.getAsJsonArray("blits")) {
                        int[] b = element.getAsJsonArray().asList().stream().mapToInt(v -> v.getAsInt()).toArray();
                        out.println("blit" + blit(regions.getOrDefault(sprites.get(b[0]).name(), missing), b));
                    }
                } finally {
                    sprites.forEach(SpriteContents::close);
                }
            }
        }
    }

    /** `b`: sprite, spriteWidth, spriteHeight, textureX, textureY, x, y, width, height. */
    private static String blit(TextureAtlasSprite sprite, int[] b) {
        if (sprite == null) return " none";
        if (b[7] == 0 || b[8] == 0) return "";
        BlitRenderState state = new BlitRenderState(null, null, new Matrix3x2f(), b[5], b[6], b[5] + b[7], b[6] + b[8],
                sprite.getU((float) b[3] / b[1]), sprite.getU((float) (b[3] + b[7]) / b[1]),
                sprite.getV((float) b[4] / b[2]), sprite.getV((float) (b[4] + b[8]) / b[2]), -1, null);
        StringBuilder line = new StringBuilder();
        VertexConsumer recorder = (VertexConsumer) Proxy.newProxyInstance(VertexConsumer.class.getClassLoader(),
                new Class<?>[] {VertexConsumer.class}, (proxy, method, values) -> {
                    if (method.getName().equals("addVertex") && values.length == 3) {
                        line.append(bits((float) values[0], (float) values[1]));
                    } else if (method.getName().equals("setUv")) {
                        line.append(bits((float) values[0], (float) values[1]));
                    } else if (method.isDefault()) {
                        return java.lang.reflect.InvocationHandler.invokeDefault(proxy, method, values);
                    }
                    return proxy;
                });
        state.buildVertices(recorder);
        return line.toString();
    }

    private static String bits(float... values) {
        StringBuilder line = new StringBuilder();
        for (float value : values) line.append(' ').append(Integer.toHexString(Float.floatToRawIntBits(value)));
        return line.toString();
    }
}
