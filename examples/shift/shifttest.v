// Shift loop demonstration (docs/ram_macro.md section 8): a bank of 4 loops of
// 16 words x 8 bits that is written, scanned with stops, rewound and partly
// rewritten under command, and that checks every word it reads.
//
//   cmd  0 stop   1 read the word at the head and move on
//        2 replace the word at the head and move on   3 rewind to word 0
//   inv  the word written at address a is f(a), or its complement; the same
//        choice is what a read expects
//   q    the word at the head at the last accepted read or write
//   err  a read did not return what was written (sticky)
// cmd and inv are registered, so a command acts one clock after it is given.
module shifttest (
    input  wire       clk,
    input  wire       rst,
    input  wire [1:0] cmd,
    input  wire       inv,
    output reg  [7:0] q,
    output reg        err,
    output wire       busy,
    output wire [6:0] pos
);
  reg [1:0] c;
  reg       i;
  wire [7:0] dout;
  wire [7:0] f = {pos[5:0], pos[1] ^ pos[4], pos[0] ^ pos[3]} ^ 8'h5a ^ {8{i}};
  wire rd = c == 2'd1, wr = c == 2'd2;

  always @(posedge clk) begin
    if (rst) begin
      c <= 2'd0;
      i <= 1'b0;
      err <= 1'b0;
    end else begin
      c <= cmd;
      i <= inv;
      if (rd && !busy && dout != f) err <= 1'b1;
    end
    if ((rd || wr) && !busy) q <= dout;
  end

  agni_shift_bank #(.W(8), .L(16), .K(4)) bank (
      .clk(clk), .rst(rst), .adv(rd | wr), .we(wr), .din(f), .rewind(c == 2'd3), .dout(dout), .busy(busy), .pos(pos));
endmodule
