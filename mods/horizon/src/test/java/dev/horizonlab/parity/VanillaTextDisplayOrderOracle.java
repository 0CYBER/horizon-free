package dev.horizonlab.parity;

import com.google.gson.*;
import com.mojang.blaze3d.ProjectionType;
import com.mojang.blaze3d.systems.RenderSystem;
import com.mojang.blaze3d.vertex.*;
import java.nio.ByteBuffer;
import java.nio.file.*;
import java.util.*;
import net.minecraft.client.gui.Font;
import net.minecraft.client.gui.font.TextRenderable;
import net.minecraft.client.renderer.SubmitNodeStorage;
import net.minecraft.client.renderer.entity.DisplayRenderer;
import net.minecraft.client.renderer.entity.state.TextDisplayEntityRenderState;
import net.minecraft.client.renderer.feature.*;
import net.minecraft.client.renderer.feature.phase.*;
import net.minecraft.client.renderer.feature.submit.SubmitNode;
import net.minecraft.client.renderer.rendertype.RenderTypes;
import net.minecraft.network.chat.Component;
import net.minecraft.network.syncher.*;
import net.minecraft.resources.Identifier;
import net.minecraft.world.entity.Display;
import net.minecraft.world.level.Level;
import org.joml.Vector3f;
import org.joml.Vector3fc;

/**
 * The order the client draws what blends of several text displays in. Each display goes through the real
 * TextDisplayRenderer.submit into a real SubmitNodeStorage; the submits its texts phase gives back become
 * vertices as TextFeatureRenderer.buildGroup makes them, and are sorted as StagedVertexBuffer does for a render
 * type with sortOnUpload. Out: the colour of each quad, in draw order. The glyphs' textures are stand-ins.
 */
public final class VanillaTextDisplayOrderOracle {
    static <T> void value(List<SynchedEntityData.DataValue<?>> out, Class<?> owner, String accessor, T value) throws Exception {
        @SuppressWarnings("unchecked")
        var key = (EntityDataAccessor<T>) VanillaBoatRiderOracle.field(owner, accessor).get(null);
        out.add(SynchedEntityData.DataValue.create(key, value));
    }

    static JsonArray order(VanillaDisplayMotionOracle.Empty level, DisplayRenderer.TextDisplayRenderer renderer, Font font, JsonObject c) throws Exception {
        var split = DisplayRenderer.TextDisplayRenderer.class.getDeclaredMethod("splitLines", Component.class, int.class);
        split.setAccessible(true);
        var storage = new SubmitNodeStorage();
        for (var element : c.getAsJsonArray("displays")) {
            JsonObject in = element.getAsJsonObject();
            var display = (Display.TextDisplay) VanillaDisplayMotionOracle.create(level, "minecraft:text_display");
            JsonArray scale = in.getAsJsonArray("scale");
            var values = new ArrayList<SynchedEntityData.DataValue<?>>();
            value(values, Display.class, "DATA_SCALE_ID",
                (Vector3fc) new Vector3f(scale.get(0).getAsFloat(), scale.get(1).getAsFloat(), scale.get(2).getAsFloat()));
            value(values, Display.TextDisplay.class, "DATA_TEXT_ID", (Component) Component.literal(in.get("text").getAsString())
                .withColor(in.get("color").getAsInt()));
            value(values, Display.TextDisplay.class, "DATA_BACKGROUND_COLOR_ID", in.get("background").getAsInt());
            value(values, Display.TextDisplay.class, "DATA_TEXT_OPACITY_ID", in.get("opacity").getAsByte());
            display.getEntityData().assignValues(values);
            display.tick();
            var state = new TextDisplayEntityRenderState();
            // DisplayRenderer.extractRenderState and its subclass's, without the camera: the displays are FIXED.
            state.renderState = display.renderState();
            state.interpolationProgress = display.calculateInterpolationProgress(1.0F);
            state.entityYRot = in.get("yaw").getAsByte() * 360 / 256.0F;
            state.textRenderState = display.textRenderState();
            state.cachedInfo = (Display.TextDisplay.CachedInfo) split.invoke(renderer, state.textRenderState.text(), state.textRenderState.lineWidth());
            JsonArray at = in.getAsJsonArray("position");
            PoseStack pose = new PoseStack();
            pose.translate(at.get(0).getAsDouble(), at.get(1).getAsDouble(), at.get(2).getAsDouble());
            renderer.submit(state, pose, storage, null);
        }
        var type = RenderTypes.textPolygonOffset(Identifier.withDefaultNamespace("page"));
        if (!type.sortOnUpload()) throw new AssertionError("textPolygonOffset is not sorted");
        JsonArray colors = new JsonArray();
        try (var bytes = new ByteBufferBuilder(1 << 16)) {
            var builder = new BufferBuilder(bytes, type.primitiveTopology(), type.format());
            storage.order(0).texts.sortInto(new FeatureRenderPhase.Output() {
                @Override public void accept(SubmitNode submit, boolean strictlyOrdered) { build(font, builder, (TextFeatureRenderer.Submit) submit); }
                @Override public <S extends SubmitNode> void acceptFeatureGroup(FeatureRendererType<S> of, Collection<S> submits, boolean strictlyOrdered) {
                    for (S submit : submits) accept(submit, strictlyOrdered);
                }
            });
            MeshData mesh = builder.build();
            if (mesh == null) return colors;
            try (mesh) {
                int count = mesh.drawState().vertexCount(), stride = type.format().getVertexSize();
                var centers = new CompactVectorArray(count / 4);
                ByteBuffer vertices = mesh.vertexBuffer();
                MeshData.decodeQuadCentroids(vertices, count, type.format(), centers, 0);
                int color = type.format().getElement("Color").offset();
                for (int quad : ProjectionType.PERSPECTIVE.vertexSorting().sort(centers)) {
                    int at = vertices.position() + quad * 4 * stride + color;
                    int argb = 0;
                    for (int channel : new int[]{3, 0, 1, 2}) argb = argb << 8 | vertices.get(at + channel) & 0xFF;
                    colors.add(String.format("%08x", argb));
                }
            }
        }
        return colors;
    }

    /** TextFeatureRenderer.buildGroup and renderText, for text without an outline. */
    static void build(Font font, VertexConsumer out, TextFeatureRenderer.Submit submit) {
        Font.GlyphVisitor visitor = new Font.GlyphVisitor() {
            @Override public void acceptRenderable(TextRenderable glyph) {
                glyph.render(new org.joml.Matrix4f(submit.pose()), out, submit.lightCoords(), false);
            }
        };
        switch (submit.content()) {
            case TextFeatureRenderer.Content.Text t -> font
                .prepareText(t.string(), t.x(), t.y(), t.color(), t.dropShadow(), false, t.backgroundColor()).visit(visitor);
            case TextFeatureRenderer.Content.StandaloneBackground b ->
                visitor.acceptRenderable(font.prepareBackground(b.x0(), b.y0(), b.x1(), b.y1(), b.color()));
        }
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        VanillaVehicleContainerOracle.reflect();
        RenderSystem.isRenderingLevel = true;
        var level = VanillaBoatRiderOracle.make(VanillaDisplayMotionOracle.Empty.class);
        VanillaBoatRiderOracle.field(Level.class, "registryAccess").set(level, ParityData.access);
        Font font = VanillaTextDisplayRenderOracle.font(ParityFont.resources());
        var renderer = VanillaBoatRiderOracle.make(DisplayRenderer.TextDisplayRenderer.class);
        VanillaBoatRiderOracle.field(DisplayRenderer.TextDisplayRenderer.class, "font").set(renderer, font);
        JsonArray out = new JsonArray();
        for (var c : JsonParser.parseString(Files.readString(Path.of(args[0]))).getAsJsonArray()) {
            JsonObject row = new JsonObject();
            row.add("name", c.getAsJsonObject().get("name"));
            row.add("colors", order(level, renderer, font, c.getAsJsonObject()));
            out.add(row);
        }
        Files.writeString(Path.of(args[1]), out.toString());
    }
}
