// 16 x 16 TPU with a batch of 64 (docs/ram_macro.md): the tpu16 design with 64-row buffers in RAM
// macros (tpu.v with RB = 6), the MNIST program on 64 test images; ROMs from tpu_prog.py --rb 6.
module tpu16b64 (input clk, input resetn,
                 output out_valid, output [5:0] out_idx, output [3:0] out_class, output [7:0] out_score, output done);
  tpu #(.N(16), .RB(6), .PFX("tpu16b64")) u (.clk(clk), .resetn(resetn), .out_valid(out_valid), .out_idx(out_idx),
    .out_class(out_class), .out_score(out_score), .done(done));
endmodule
