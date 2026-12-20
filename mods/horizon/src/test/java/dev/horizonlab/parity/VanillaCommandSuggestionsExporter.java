package dev.horizonlab.parity;

import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.tree.ArgumentCommandNode;
import com.mojang.brigadier.tree.CommandNode;
import java.io.PrintWriter;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.commands.CommandBuildContext;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.commands.suggestions.CustomSuggestion;
import net.minecraft.commands.suggestions.SerializableCustomSuggestion;
import net.minecraft.commands.suggestions.SuggestLiteralString;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.resources.Identifier;
import net.minecraft.world.flag.FeatureFlags;

/**
 * Lists the argument nodes of vanilla's full command tree (the ALL selection
 * the commands report shows) that carry a custom suggestion provider, with
 * the provider's network name. Since 26.4 a provider is a CustomSuggestion
 * and ClientboundCommandsPacket sends its serializable form
 * (unwrapOrThrow(...).serializable()); the name is that form's type in the
 * command_suggestion_type registry (minecraft:ask_server for server-only
 * providers, whose serializable form is AskServer). A literal provider
 * (SuggestLiteralString) also prints its values as further tab-separated
 * columns. One line per node: the path of node names from the root, space
 * separated, a tab, the provider id, then any literal values.
 */
public final class VanillaCommandSuggestionsExporter {
    public static void main(String[] args) throws Exception {
        ParityData.init();
        CommandDispatcher<CommandSourceStack> dispatcher = new CommandDispatcher<>();
        Commands.registerVanillaCommands(dispatcher, Commands.CommandSelection.ALL,
            CommandBuildContext.simple(FeatureFlags.VANILLA_SET));
        try (PrintWriter out = new PrintWriter(Files.newBufferedWriter(Path.of(args[0])))) {
            walk(dispatcher.getRoot(), "", out);
        }
    }

    static void walk(CommandNode<CommandSourceStack> node, String path, PrintWriter out) {
        for (CommandNode<CommandSourceStack> child : node.getChildren()) {
            String childPath = path.isEmpty() ? child.getName() : path + " " + child.getName();
            if (child instanceof ArgumentCommandNode<CommandSourceStack, ?> arg && arg.getCustomSuggestions() != null) {
                SerializableCustomSuggestion suggestion =
                    CustomSuggestion.unwrapOrThrow(arg.getCustomSuggestions()).serializable();
                Identifier name = BuiltInRegistries.COMMAND_SUGGESTION_TYPE.getKey(suggestion.type());
                if (name == null) {
                    throw new IllegalStateException("unregistered suggestion type " + suggestion.type());
                }
                out.print(childPath + "\t" + name);
                if (suggestion instanceof SuggestLiteralString literal) {
                    for (String value : literal.values()) {
                        out.print("\t" + value);
                    }
                }
                out.println();
            }
            walk(child, childPath, out);
        }
    }
}
