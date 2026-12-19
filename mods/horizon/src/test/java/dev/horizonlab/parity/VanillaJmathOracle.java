package dev.horizonlab.parity;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;

// Same big-endian records as jmath_probe.rs, including raw NaN bits.
public final class VanillaJmathOracle {
    public static void main(String[] args) throws IOException {
        var in = new DataInputStream(new BufferedInputStream(System.in));
        var out = new DataOutputStream(new BufferedOutputStream(System.out));
        for (long remaining = in.readLong(); remaining > 0; remaining--) {
            double x = in.readDouble();
            double y = in.readDouble();
            float single = in.readFloat();
            double cubeRoot = Math.cbrt(x);
            double[] values = {
                cubeRoot, cubeRoot, StrictMath.cbrt(x), Math.pow(x, y),
                Math.sin(x), Math.cos(x), Math.tan(x),
                Math.exp(x), Math.log(x), Math.log10(x),
                Math.atan2(x, y), Math.atan(x), Math.asin(x), Math.acos(x), Math.hypot(x, y)
            };
            for (double value : values) {
                out.writeLong(Double.doubleToRawLongBits(value));
            }
            out.writeLong(Math.round(x));
            out.writeLong(Math.round(single));
        }
        out.flush();
    }
}
