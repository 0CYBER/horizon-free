package dev.horizonlab.parity;

import java.lang.classfile.ClassFile;
import java.lang.classfile.MethodModel;
import java.lang.classfile.MethodTransform;
import java.lang.classfile.instruction.InvokeInstruction;
import java.lang.constant.ClassDesc;
import java.lang.constant.ConstantDescs;
import java.lang.constant.MethodTypeDesc;
import java.lang.instrument.ClassFileTransformer;
import java.lang.instrument.Instrumentation;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.security.ProtectionDomain;

/**
 * Test-only Java agent: dumps vanilla's per-tick state as JSONL in the shared state dump format
 * (docs/shared-state-dump.md), for comparison with a state-digest Horizon server. tools/state_dump.py
 * builds and loads it, with the option {@code <path>|<uniquifier>|<entityId>|<levelSeed>} (the last
 * three optional). It rewrites ServerLevel.tick into a wrapper around the renamed original, because
 * copying a method body with inserted calls makes the class-file API's stack-map generator reject
 * frames the inserted code shifts; the verbatim rename copies cleanly.
 *
 * <p>This class references no Minecraft types: verifying it at premain would load ServerLevel before
 * the transformer below is registered, and the rewrite would never happen. The dump itself is
 * {@link StateDump}, reached reflectively on the first hooked tick.
 */
public final class StateDumpAgent {
    private static final String TARGET = "net/minecraft/server/level/ServerLevel";
    private static final String IMPL_NAME = "tick$stateDumpImpl";
    static final boolean DISPATCH = Boolean.getBoolean("horizon.stateDump.dispatch");

    private static Method before;
    private static Method after;

    /** The rewritten ServerLevel.tick's entry hook. */
    public static void beforeTick(Object level) {
        invoke(beforeMethod(), level);
    }

    /** The rewritten ServerLevel.tick's exit hook: one JSONL line per tick. */
    public static void afterTick(Object level) {
        invoke(afterMethod(), level);
    }

    private static Method beforeMethod() {
        if (before == null) {
            before = dumperMethod("beforeTick");
        }
        return before;
    }

    private static Method afterMethod() {
        if (after == null) {
            after = dumperMethod("afterTick");
        }
        return after;
    }

    private static Method dumperMethod(String name) {
        try {
            return Class.forName("dev.horizonlab.parity.StateDump").getMethod(name, Object.class);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException("StateDump." + name + " not found", e);
        }
    }

    private static void invoke(Method method, Object level) {
        try {
            method.invoke(null, level);
        } catch (InvocationTargetException e) {
            Throwable cause = e.getCause();
            if (cause instanceof RuntimeException runtime) {
                throw runtime;
            }
            if (cause instanceof Error error) {
                throw error;
            }
            throw new IllegalStateException("StateDump hook failed", cause);
        } catch (IllegalAccessException e) {
            throw new IllegalStateException("StateDump hook not accessible", e);
        }
    }

    public static void premain(String options, Instrumentation instrumentation) {
        var levelDesc = ClassDesc.of("net.minecraft.server.level.ServerLevel");
        var hookType = MethodTypeDesc.of(ConstantDescs.CD_void, ConstantDescs.CD_Object);
        instrumentation.addTransformer(new ClassFileTransformer() {
            @Override
            public byte[] transform(ClassLoader loader, String name, Class<?> redefined, ProtectionDomain domain, byte[] bytes) {
                if (loader == null || !TARGET.equals(name)) {
                    return null;
                }
                try {
                    return rewrite(bytes, levelDesc, hookType);
                } catch (Throwable error) {
                    error.printStackTrace();
                    Runtime.getRuntime().halt(3);
                    return null;
                }
            }
        });
        // After the transformer is in: loading the dumper may load ServerLevel, which must be rewritten.
        try {
            Class.forName("dev.horizonlab.parity.StateDump").getMethod("open", String.class).invoke(null, options);
        } catch (IllegalAccessException | InvocationTargetException e) {
            throw new IllegalStateException("StateDump.open failed", e);
        } catch (ClassNotFoundException | NoSuchMethodException e) {
            throw new IllegalStateException("StateDump not found", e);
        }
    }

    private static byte[] rewrite(byte[] bytes, ClassDesc levelDesc, MethodTypeDesc hookType) {
        ClassFile files = ClassFile.of();
        boolean[] found = {false};
        int[] hooks = new int[2];
        var dumper = ClassDesc.of("dev.horizonlab.parity.StateDump");
        var entity = ClassDesc.of("net.minecraft.world.entity.Entity");
        var dispatchType = MethodTypeDesc.of(ConstantDescs.CD_void, entity);
        var supplier = ClassDesc.of("java.util.function.BooleanSupplier");
        var tickType = MethodTypeDesc.of(ConstantDescs.CD_void, supplier);
        byte[] rewritten = files.transformClass(files.parse(bytes), (builder, element) -> {
            if (element instanceof MethodModel method && method.methodName().equalsString("tick")
                    && method.methodType().equalsString(tickType.descriptorString())) {
                found[0] = true;
                int flags = method.flags().flagsMask();
                builder.withMethodBody(IMPL_NAME, tickType, flags, code -> method.code().ifPresent(cm -> {
                    cm.elementList().forEach(el -> code.with(el));
                    cm.exceptionHandlers().forEach(h -> code.with(h));
                }));
                builder.withMethodBody("tick", tickType, flags, code -> {
                    var agent = ClassDesc.of("dev.horizonlab.parity.StateDumpAgent");
                    code.aload(0).invokestatic(agent, "beforeTick", hookType);
                    code.aload(0).aload(1).invokevirtual(levelDesc, IMPL_NAME, tickType);
                    code.aload(0).invokestatic(agent, "afterTick", hookType);
                    code.return_();
                });
            } else if (DISPATCH && element instanceof MethodModel method
                    && (method.methodName().equalsString("tickNonPassenger")
                        || method.methodName().equalsString("tickPassenger"))) {
                // Method entry is too early: tickPassenger can reject a removed, dismounted or
                // unlisted rider. Replace the call *inside* the gate, with the same stack effect
                // and instruction width. The hook performs the original commonTick exactly once.
                boolean rider = method.methodName().equalsString("tickPassenger");
                builder.transformMethod(method, MethodTransform.transformingCode((code, el) -> {
                    if (el instanceof InvokeInstruction call && call.owner().asSymbol().equals(entity)
                            && call.name().equalsString("commonTick") && call.type().equalsString("()V")) {
                        hooks[rider ? 1 : 0]++;
                        code.invokestatic(dumper, rider ? "tickPassenger" : "tickRoot", dispatchType);
                    } else {
                        code.with(el);
                    }
                }));
            } else {
                builder.with(element);
            }
        });
        if (!found[0]) {
            throw new IllegalStateException("ServerLevel has no tick(BooleanSupplier)V");
        }
        if (DISPATCH && (hooks[0] != 1 || hooks[1] != 1)) {
            throw new IllegalStateException("Expected one Entity.commonTick per dispatch site, found "
                + hooks[0] + " root, " + hooks[1] + " passenger");
        }
        return rewritten;
    }
}
