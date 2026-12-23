// One full default tape bank (32 bits x 3,584 words, LATENCY 2) read every
// clock into a 32-bit signature register: shift, feedback x^32 + x^22 + x^2
// + x + 1, xor the word. The signature depends on every bit of every word
// and on the order, so one wrong, repeated or skipped word changes it.
module tape32 (
    input             clk,
    input             rst,
    input             go,
    output reg [31:0] sig
);
  wire [31:0] q;
  agni_tape #(
      .LANES(1), .WIDTH(32), .DEPTH(3584), .LATENCY(2), .IMAGE("tape32.hex")
  ) tape (
      .clk(clk), .rewind(rst), .advance(go), .q(q)
  );
  // the word read by an edge is registered from q two edges later
  reg v1, v2;
  wire [31:0] next = {sig[30:0], 1'b0} ^ ({32{sig[31]}} & 32'h0040_0007) ^ q;
  always @(posedge clk)
    if (rst) begin
      sig <= 32'd0;
      v1  <= 1'b0;
      v2  <= 1'b0;
    end else begin
      v1 <= go;
      v2 <= v1;
      if (v2) sig <= next;
    end
endmodule
