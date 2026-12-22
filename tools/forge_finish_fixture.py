"""Build a synthetic 1.20.1 pack for horizon-port-pack import (JDK 17, no game files).

Run python3 tools/forge_finish_fixture.py /tmp/timed.zip, then import, inventory
--offline and carry. In survival hold use for 20 ticks with two timed:token.
One should remain. Release early or use timed:unsupported and both should remain.
"""

import io
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

WORLD = "net.minecraft.world"
FORGE = "net.minecraftforge.registries"
IMPORTS = """
import net.minecraft.world.*;
import net.minecraft.world.item.*;
import net.minecraft.world.level.Level;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.player.Player;
import net.minecraftforge.registries.*;
"""
# Only compile-time signatures. No stubs ship in the jar.
STUBS = {
    "InteractionHand": "",
    "InteractionResultHolder<T>": """
        public static <T> InteractionResultHolder<T> consume(T v) { return null; }""",
    "level.Level": "public boolean isClientSide;",
    "entity.LivingEntity": "",
    "entity.player.Player": """
        public void startUsingItem(InteractionHand hand) {}
        public ItemStack getItemInHand(InteractionHand hand) { return null; }""",
    "item.ItemStack": "public void shrink(int n) {}",
    "item.Item": """
        public static class Properties {}
        public Item(Properties properties) {}
        public int getUseDuration(ItemStack s) { return 0; }
        public InteractionResultHolder<ItemStack> use(Level l, Player p, InteractionHand h) { return null; }
        public ItemStack finishUsingItem(ItemStack s, Level l, LivingEntity e) { return s; }""",
}
REGISTRY = {
    "IForgeRegistry<T>": "",
    "ForgeRegistries": "public static IForgeRegistry<Item> ITEMS;",
    "RegistryObject<T>": "",
    "DeferredRegister<T>": """
        public static <T> DeferredRegister<T> create(IForgeRegistry<T> r, String id) { return null; }
        public <U extends T> RegistryObject<U> register(String id, java.util.function.Supplier<U> s) { return null; }""",
}
ITEM = """
    public NAME() { super(new Properties()); }
    public int getUseDuration(ItemStack stack) { return 20; }
    public InteractionResultHolder<ItemStack> use(Level level, Player player, InteractionHand hand) {
        player.startUsingItem(hand);
        return InteractionResultHolder.consume(player.getItemInHand(hand));
    }
    private static void extra() {}
    public ItemStack finishUsingItem(ItemStack stack, Level level, LivingEntity entity) {
        if (!level.isClientSide) {
            stack.shrink(1);
            EXTRA
        }
        return stack;
    }
"""
TOML = """
modLoader="javafml"
loaderVersion="[47,)"
license="MIT"
[[mods]]
modId="timed"
version="1.0"
displayName="Timed use"
[[dependencies.timed]]
modId="minecraft"
mandatory=true
versionRange="[1.20.1,1.21)"
ordering="NONE"
side="BOTH"
"""


def build(root, output):
    def write(package, name, body):
        path = root / (name.split()[0].split("<")[0] + ".java")
        path.write_text(f"package {package};\n{IMPORTS}public class {name} {{\n{body}\n}}")

    for base, stubs in [(WORLD, STUBS), (FORGE, REGISTRY)]:
        for key, body in stubs.items():
            package, name = (base + "." + key).rsplit(".", 1)
            write(package, name, body)
    for name, extra in [
        ("First", ""),
        ("Second", "extra();"),
        ("Third", "try { extra(); } catch (RuntimeException ignored) {}"),
    ]:
        write("sample", name + " extends Item", ITEM.replace("NAME", name).replace("EXTRA", extra))
    write("sample", "Registration", """
        static final DeferredRegister<Item> ITEMS = DeferredRegister.create(ForgeRegistries.ITEMS, "timed");
        static final RegistryObject<Item> A = ITEMS.register("token", First::new);
        static final RegistryObject<Item> B = ITEMS.register("unsupported", Second::new);
        static final RegistryObject<Item> C = ITEMS.register("caught", Third::new);
    """)
    subprocess.run(["javac", "--release", "17", "-d", root, *root.glob("*.java")], check=True)
    jar = io.BytesIO()
    with zipfile.ZipFile(jar, "w") as z:
        z.writestr("META-INF/mods.toml", TOML)
        for path in (root / "sample").glob("*.class"):
            z.write(path, path.relative_to(root))
        for item in ["token", "unsupported", "caught"]:
            z.writestr(f"assets/timed/models/item/{item}.json", '{"parent":"minecraft:item/stick"}')
    with zipfile.ZipFile(output, "x") as pack:
        pack.writestr("mmc-pack.json", '{"components":[{"uid":"net.minecraft","version":"1.20.1"},'
                      '{"uid":"net.minecraftforge","version":"47.2.0"}]}')
        pack.writestr(".minecraft/mods/timed.jar", jar.getvalue())


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        build(Path(temp), sys.argv[1])
