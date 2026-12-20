package dev.horizonlab.parity;
import com.google.gson.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import net.minecraft.world.level.chunk.CarvingMask;

/** Original transport invoking the pinned vanilla carving mask directly. */
public final class VanillaCarvingMaskOracle {
    private static boolean carve(CarvingMask mask,JsonArray q) {
        try {mask.carve(q.get(0).getAsInt(),q.get(1).getAsInt(),q.get(2).getAsInt());return true;}
        catch(IndexOutOfBoundsException error){return false;}
    }
    private static final class VisitorFailure extends RuntimeException {}
    private interface ColumnVisitor {void visit(int x,int z,int low,int high);}
    // 26.4 removed CarvingMask.visit; its BitSet layout and index formula are unchanged, so
    // replicate the packed-run traversal (runs split at column boundaries, next search starts
    // after the selected run) over the live bits, including aliased indices beyond 256 columns.
    private static void visit(CarvingMask mask,ColumnVisitor visitor) {
        java.util.BitSet bits;
        try {var field=CarvingMask.class.getDeclaredField("mask");field.setAccessible(true);bits=(java.util.BitSet)field.get(mask);}
        catch(ReflectiveOperationException error){throw new AssertionError(error);}
        int height=mask.maxY()-mask.minY()+1;
        int start=bits.nextSetBit(0);
        while(start>=0) {
            int end=bits.nextClearBit(start)-1;
            int segment=start;
            while(true) {
                int column=segment/height;
                int segmentEnd=Math.min(end,(column+1)*height-1);
                int base=column*height;
                visitor.visit((column>>4)&15,column&15,mask.minY()+(segment-base),mask.minY()+(segmentEnd-base));
                if(segmentEnd==end)break;
                segment=segmentEnd+1;
            }
            start=bits.nextSetBit(end+1);
        }
    }
    public static void main(String[] args) throws Exception {
        Path dir=Path.of(args[1]);
        try(var out=new PrintWriter(Files.newBufferedWriter(dir.resolve(args[0]+".txt"),StandardCharsets.UTF_8))) {
            for(String line:Files.readAllLines(dir.resolve("inputs.txt"))) {
                var f=JsonParser.parseString(line).getAsJsonObject();var mask=new CarvingMask(f.get("min").getAsInt(),f.get("max").getAsInt());
                out.println("mask "+mask.minY()+" "+mask.maxY());
                for(var value:f.getAsJsonArray("ops")) {
                    var op=value.getAsJsonObject();
                    switch(op.get("kind").getAsString()) {
                        case "carve" -> out.println("carve "+(carve(mask,op.getAsJsonArray("pos"))?"ok":"error"));
                        case "fill" -> {
                            var b=op.getAsJsonArray("box");int calls=0;
                            for(int x=b.get(0).getAsInt();x<=b.get(1).getAsInt();x++)for(int z=b.get(4).getAsInt();z<=b.get(5).getAsInt();z++) {
                                int low=b.get(2).getAsInt(),high=b.get(3).getAsInt();
                                for(int dy=0;dy<=(long)high-low;dy++){mask.carve(x,low+dy,z);calls++;}
                            }
                            out.println("fill "+calls);
                        }
                        case "visit" -> {
                            int[] calls={0};boolean ok=true;
                            try {visit(mask,(x,z,low,high)->{
                                out.println("column "+x+" "+z+" "+low+" "+high);int previous=calls[0]++;
                                var points=op.getAsJsonObject("add").get(Integer.toString(previous));
                                if(points!=null)for(var q:points.getAsJsonArray())out.println("add "+(carve(mask,q.getAsJsonArray())?"ok":"error"));
                                if(previous==op.get("fail").getAsInt())throw new VisitorFailure();
                            });}catch(VisitorFailure error){ok=false;}
                            out.println("visit "+(ok?"ok":"error")+" "+calls[0]);
                        }
                        case "read" -> {visit(mask,(x,z,low,high)->out.println("column "+x+" "+z+" "+low+" "+high));out.println("read");}
                        default -> throw new IllegalArgumentException("unknown operation");
                    }
                    out.println("empty "+mask.isEmpty());
                }
            }
        }
    }
}
