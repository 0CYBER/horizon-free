//! Binary counterpart of VanillaJmathOracle.java. Column order lives in jmath_oracle.py.
use std::io::{self, BufWriter, Read, Write};

use horizon_core::jmath;

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = BufWriter::new(io::stdout().lock());
    let mut word = [0; 8];
    input.read_exact(&mut word)?;
    for _ in 0..u64::from_be_bytes(word) {
        input.read_exact(&mut word)?;
        let x = f64::from_be_bytes(word);
        input.read_exact(&mut word)?;
        let y = f64::from_be_bytes(word);
        let mut single = [0; 4];
        input.read_exact(&mut single)?;
        // Compare the portable candidate to both Math and StrictMath.
        let portable = jmath::fdlibm::cbrt(x);
        for value in [
            jmath::cbrt(x),
            portable,
            portable,
            jmath::pow(x, y),
            jmath::sin(x),
            jmath::cos(x),
            jmath::tan(x),
            jmath::exp(x),
            jmath::log(x),
            jmath::log10(x),
            jmath::atan2(x, y),
            jmath::atan(x),
            jmath::asin(x),
            jmath::acos(x),
            jmath::hypot(x, y),
        ] {
            output.write_all(&value.to_be_bytes())?;
        }
        output.write_all(&jmath::round(x).to_be_bytes())?;
        let rounded = jmath::round_f32(f32::from_be_bytes(single));
        output.write_all(&i64::from(rounded).to_be_bytes())?;
    }
    output.flush()
}
