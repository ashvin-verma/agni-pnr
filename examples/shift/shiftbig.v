// Two shift loops of 512 words x 64 bits (64 kbit) inside a design
// (docs/ram_macro.md section 8.8): a bank that is written, scanned with stops,
// rewound and partly rewritten under command, and a checksum of every word read.
//
//   cmd  0 stop   1 read the word at the head and move on
//        2 replace the word at the head and move on   3 rewind to word 0
//   sum  the low byte of the checksum: cs <= rotate(cs) ^ word at every read, so
//        every bit of every word read passes through it within 64 reads
// The words written come from a 32-bit LFSR that steps at every write (the high
// half is the low half rotated by 7: every bit position gets its own phase).
// cmd is registered, so a command acts one clock after it is given.
module shiftbig (
    input  wire        clk,
    input  wire        rst,
    input  wire [1:0]  cmd,
    output wire [7:0]  sum,
    output wire        busy,
    output wire [10:0] pos
);
  reg [1:0]  c;
  reg [31:0] r;
  reg [63:0] cs;
  wire [63:0] dout;
  wire rd = c == 2'd1, wr = c == 2'd2;

  always @(posedge clk) begin
    if (rst) begin
      c <= 2'd0;
      r <= 32'h1;
      cs <= 64'd0;
    end else begin
      c <= cmd;
      if (wr && !busy) r <= {r[30:0], r[31] ^ r[21] ^ r[1] ^ r[0]};
      if (rd && !busy) cs <= {cs[62:0], cs[63]} ^ dout;
    end
  end
  assign sum = cs[7:0];

  agni_shift_bank #(.W(64), .L(512), .K(2)) bank (
      .clk(clk), .rst(rst), .adv(rd | wr), .we(wr), .din({r[24:0], r[31:25], r}), .rewind(c == 2'd3),
      .dout(dout), .busy(busy), .pos(pos));
endmodule
